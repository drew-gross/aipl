//! Stack-slot coalescing: slots whose contents are never live at the same time share one.
//!
//! Codegen gives every struct, result and optional temporary a stack slot of its own, and Cranelift
//! lays out every explicit slot a function declares, so a function's frame is the sum of all its
//! temporaries even where they cannot coexist: the arms of a `match` build their results in
//! separate slots although only one arm runs. A recursive function whose body is such a `match`
//! pays that sum once per level of recursion.
//!
//! This pass runs on the finished function. A slot is only ever touched through `stack_addr`, so a
//! slot is *accessed* wherever that instruction's result, or a value computed from it, is used:
//!
//! - A value's *slots* are the ones its address may point into: a `stack_addr` result points into its
//!   slot, `iadd`/`select`/... of such a value into the same, and a block parameter into whatever
//!   the branches pass it.
//! - A slot is *live* at a point when an access to it can be reached from the point and the point can
//!   be reached from an access: the contents have to survive between the two. This is computed over
//!   whole blocks, with the first and last access narrowing the block that holds them.
//! - Two slots whose live ranges overlap anywhere keep their own storage. The others are merged, the
//!   merged slot taking the larger size and alignment.
//!
//! A slot whose address could outlive that picture is left alone: one whose address is stored to
//! memory, returned, or consumed by an instruction this pass does not know. A call that takes an
//! address is taken to borrow it for the call, as the calling convention does.

use cranelift_codegen::entity::{EntityRef, PrimaryMap};
use cranelift_codegen::ir::{
    Block, BlockArg, Function, Inst, InstructionData, Opcode, StackSlot, StackSlotData, Value,
    ValueDef,
};
use std::collections::HashMap;

/// A set of slots, by index.
#[derive(Clone, PartialEq)]
struct Bits(Vec<u64>);

impl Bits {
    fn new(slots: usize) -> Bits {
        Bits(vec![0; slots.div_ceil(64)])
    }

    fn insert(&mut self, slot: usize) -> bool {
        let (word, bit) = (slot / 64, 1u64 << (slot % 64));
        let was = self.0[word] & bit != 0;
        self.0[word] |= bit;
        !was
    }

    fn contains(&self, slot: usize) -> bool {
        self.0[slot / 64] & (1u64 << (slot % 64)) != 0
    }

    /// Add every member of `other`; whether that added any.
    fn union_with(&mut self, other: &Bits) -> bool {
        let mut changed = false;
        for (mine, theirs) in self.0.iter_mut().zip(&other.0) {
            let merged = *mine | *theirs;
            changed |= merged != *mine;
            *mine = merged;
        }
        changed
    }

    fn is_empty(&self) -> bool {
        self.0.iter().all(|word| *word == 0)
    }

    fn members(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(w, word)| {
            (0..64)
                .filter(move |b| word & (1u64 << b) != 0)
                .map(move |b| w * 64 + b)
        })
    }
}

/// How an instruction treats a value that may be a slot's address.
enum Use {
    /// The result is an address into the same slots (`iadd`, `select`, ...).
    Preserves,
    /// The address is read through, or borrowed for the instruction.
    Borrows,
    /// The first operand is stored, so the address outlives the instruction.
    Stores,
    /// Anything else: the slots are left alone.
    Unknown,
}

fn use_of(opcode: Opcode) -> Use {
    match opcode {
        Opcode::Iadd
        | Opcode::Isub
        | Opcode::Select
        | Opcode::SelectSpectreGuard
        | Opcode::Bitcast => Use::Preserves,
        Opcode::Load
        | Opcode::Uload8
        | Opcode::Uload16
        | Opcode::Uload32
        | Opcode::Sload8
        | Opcode::Sload16
        | Opcode::Sload32
        | Opcode::Call
        | Opcode::CallIndirect
        | Opcode::Icmp
        | Opcode::Brif
        | Opcode::Jump
        | Opcode::BrTable => Use::Borrows,
        Opcode::Store | Opcode::Istore8 | Opcode::Istore16 | Opcode::Istore32 => Use::Stores,
        _ => Use::Unknown,
    }
}

/// The work a pathological function may cost before the pass gives up on it.
const BUDGET: usize = 40_000_000;

/// What happens to one class of address values in one block.
#[derive(Clone, Copy)]
struct Span {
    first: u32,
    last: u32,
    /// Where the class's one root (a `stack_addr` or a block parameter) is defined, if it is here.
    root: Option<u32>,
}

impl Span {
    fn at(position: u32) -> Span {
        Span {
            first: position,
            last: position,
            root: None,
        }
    }

    fn touch(&mut self, position: u32) {
        self.first = self.first.min(position);
        self.last = self.last.max(position);
    }
}

/// Whether `inst` computes an address from exactly one address (`iadd p, 8`), which is `p` again.
fn is_one_address_in_one_out(
    func: &Function,
    inst: Inst,
    class_of: &HashMap<Value, usize>,
) -> bool {
    matches!(use_of(func.dfg.insts[inst].opcode()), Use::Preserves)
        && func
            .dfg
            .inst_args(inst)
            .iter()
            .filter(|arg| class_of.contains_key(*arg))
            .count()
            == 1
}

fn find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

/// Merge the slots of `func` that are never live together, and return where each old slot went:
/// `None` for one nothing uses, which is gone. `None` overall when nothing changed.
pub(crate) fn coalesce(func: &mut Function) -> Option<Vec<Option<StackSlot>>> {
    let count = func.sized_stack_slots.len();
    if count < 2 {
        return None;
    }
    let blocks: Vec<Block> = func.layout.blocks().collect();
    let block_index: HashMap<Block, usize> =
        blocks.iter().enumerate().map(|(i, b)| (*b, i)).collect();
    let insts: Vec<Vec<Inst>> = blocks
        .iter()
        .map(|b| func.layout.block_insts(*b).collect())
        .collect();

    // What each value may point into, to a fixpoint (block parameters close loops).
    let mut points: HashMap<Value, Bits> = HashMap::new();
    let mut work = 0usize;
    loop {
        let mut changed = false;
        for list in &insts {
            for inst in list {
                work += 1;
                let data = &func.dfg.insts[*inst];
                if let InstructionData::StackAddr { stack_slot, .. } = data {
                    let result = func.dfg.first_result(*inst);
                    let entry = points.entry(result).or_insert_with(|| Bits::new(count));
                    changed |= entry.insert(stack_slot.index());
                    continue;
                }
                for call in
                    data.branch_destination(&func.dfg.jump_tables, &func.dfg.exception_tables)
                {
                    let target = call.block(&func.dfg.value_lists);
                    let params = func.dfg.block_params(target);
                    for (param, arg) in params.iter().zip(call.args(&func.dfg.value_lists)) {
                        let BlockArg::Value(arg) = arg else { continue };
                        if let Some(from) = points.get(&arg).cloned() {
                            let entry = points.entry(*param).or_insert_with(|| Bits::new(count));
                            changed |= entry.union_with(&from);
                        }
                    }
                }
                if matches!(use_of(data.opcode()), Use::Preserves) {
                    let mut merged = Bits::new(count);
                    for arg in func.dfg.inst_args(*inst) {
                        if let Some(from) = points.get(arg) {
                            merged.union_with(from);
                        }
                    }
                    if !merged.is_empty() {
                        let result = func.dfg.first_result(*inst);
                        let entry = points.entry(result).or_insert_with(|| Bits::new(count));
                        changed |= entry.union_with(&merged);
                    }
                }
            }
        }
        if !changed {
            break;
        }
        if work > BUDGET {
            return None;
        }
    }

    // Address values that are one value to the eye of liveness: `iadd p, 8` is `p` again, so
    // the offsets of one address do not count as several addresses alive together.
    let mut derived: Vec<Value> = points.keys().copied().collect();
    derived.sort_by_key(|v| v.index());
    let index_of: HashMap<Value, usize> =
        derived.iter().enumerate().map(|(i, v)| (*v, i)).collect();
    let mut parent: Vec<usize> = (0..derived.len()).collect();
    for list in &insts {
        for inst in list {
            if !matches!(use_of(func.dfg.insts[*inst].opcode()), Use::Preserves) {
                continue;
            }
            let Some(result) = func.dfg.inst_results(*inst).first() else {
                continue;
            };
            let Some(result) = index_of.get(result) else {
                continue;
            };
            // One address in is the same address out. Two (`select c, p, q`) make a value that is
            // either, which is a new value: `p` and `q` stay what they are.
            let pointers: Vec<usize> = func
                .dfg
                .inst_args(*inst)
                .iter()
                .filter_map(|arg| index_of.get(arg).copied())
                .collect();
            if let [only] = pointers[..] {
                let (a, b) = (find(&mut parent, *result), find(&mut parent, only));
                parent[a] = b;
            }
        }
    }
    let mut class_ids: HashMap<usize, usize> = HashMap::new();
    let mut class_of: HashMap<Value, usize> = HashMap::new();
    for (i, v) in derived.iter().enumerate() {
        let root = find(&mut parent, i);
        let next = class_ids.len();
        let class = *class_ids.entry(root).or_insert(next);
        class_of.insert(*v, class);
    }
    let classes = class_ids.len();
    let mut class_points: Vec<Bits> = (0..classes).map(|_| Bits::new(count)).collect();
    let mut roots = vec![0u32; classes];
    for v in &derived {
        let class = class_of[v];
        class_points[class].union_with(&points[v]);
        let is_root = match func.dfg.value_def(*v) {
            ValueDef::Param(..) | ValueDef::Union(..) => true,
            ValueDef::Result(inst, _) => !is_one_address_in_one_out(func, inst, &class_of),
        };
        if is_root {
            roots[class] += 1;
        }
    }

    // Per block: what happens to each class of address values, and where each slot is accessed.
    // A parameter is defined at position 0 and the instruction at index `i` at `i + 1`.
    let mut pinned = Bits::new(count);
    let mut accessed: Vec<Bits> = (0..blocks.len()).map(|_| Bits::new(count)).collect();
    let mut events: Vec<HashMap<usize, Span>> = vec![HashMap::new(); blocks.len()];
    let mut slot_span: Vec<HashMap<usize, (u32, u32)>> = vec![HashMap::new(); blocks.len()];
    let mut addresses = vec![0u32; count];
    for (b, list) in insts.iter().enumerate() {
        for param in func.dfg.block_params(blocks[b]) {
            if let Some(class) = class_of.get(param) {
                let mut span = Span::at(0);
                if roots[*class] == 1 {
                    span.root = Some(0);
                }
                events[b]
                    .entry(*class)
                    .and_modify(|s| s.touch(0))
                    .or_insert(span);
            }
        }
        for (i, inst) in list.iter().enumerate() {
            let position = i as u32 + 1;
            let data = &func.dfg.insts[*inst];
            let mut touched = Bits::new(count);
            if let InstructionData::StackAddr { stack_slot, .. } = data {
                touched.insert(stack_slot.index());
                addresses[stack_slot.index()] += 1;
            }
            let mut args: Vec<Value> = func.dfg.inst_args(*inst).to_vec();
            for call in data.branch_destination(&func.dfg.jump_tables, &func.dfg.exception_tables) {
                for arg in call.args(&func.dfg.value_lists) {
                    if let BlockArg::Value(v) = arg {
                        args.push(v);
                    }
                }
            }
            for arg in &args {
                if let Some(from) = points.get(arg) {
                    touched.union_with(from);
                }
                if let Some(class) = class_of.get(arg) {
                    events[b]
                        .entry(*class)
                        .and_modify(|s| s.touch(position))
                        .or_insert(Span::at(position));
                }
            }
            if let Some(result) = func.dfg.inst_results(*inst).first() {
                if let Some(class) = class_of.get(result) {
                    let root =
                        !is_one_address_in_one_out(func, *inst, &class_of) && roots[*class] == 1;
                    events[b]
                        .entry(*class)
                        .and_modify(|s| {
                            s.touch(position);
                            if root {
                                s.root = Some(position);
                            }
                        })
                        .or_insert(Span {
                            first: position,
                            last: position,
                            root: root.then_some(position),
                        });
                }
            }
            if touched.is_empty() {
                continue;
            }
            match use_of(data.opcode()) {
                Use::Preserves | Use::Borrows => {}
                Use::Stores => {
                    // Operands are `[value, address]`: only the value escapes.
                    if let Some(from) = args.first().and_then(|v| points.get(v)) {
                        pinned.union_with(from);
                    }
                }
                Use::Unknown => {
                    if !matches!(data, InstructionData::StackAddr { .. }) {
                        pinned.union_with(&touched);
                    }
                }
            }
            for slot in touched.members() {
                accessed[b].insert(slot);
                let entry = slot_span[b].entry(slot).or_insert((position, position));
                entry.1 = position;
            }
        }
    }

    // Liveness is of two kinds. An address value is live from its definition to its last use, and
    // a slot reached only through values of one root can be read only while one of them is, so it
    // is live exactly then. A slot addressed more than once (a `mut` binding is addressed afresh at
    // every use) keeps its contents between accesses, so it is live wherever one access can reach
    // another.
    let successors: Vec<Vec<usize>> = insts
        .iter()
        .map(|list| {
            let mut out = Vec::new();
            if let Some(last) = list.last() {
                let data = &func.dfg.insts[*last];
                for call in
                    data.branch_destination(&func.dfg.jump_tables, &func.dfg.exception_tables)
                {
                    out.push(block_index[&call.block(&func.dfg.value_lists)]);
                }
            }
            out
        })
        .collect();
    let mut predecessors: Vec<Vec<usize>> = vec![Vec::new(); blocks.len()];
    for (b, out) in successors.iter().enumerate() {
        for s in out {
            predecessors[*s].push(b);
        }
    }
    let mut gen_in: Vec<Bits> = (0..blocks.len()).map(|_| Bits::new(classes)).collect();
    let mut kill: Vec<Bits> = (0..blocks.len()).map(|_| Bits::new(classes)).collect();
    for b in 0..blocks.len() {
        for (class, span) in &events[b] {
            match span.root {
                Some(root) if roots[*class] == 1 => {
                    kill[b].insert(*class);
                    if span.first < root {
                        gen_in[b].insert(*class);
                    }
                }
                _ => {
                    gen_in[b].insert(*class);
                }
            }
        }
    }
    let mut live_in: Vec<Bits> = gen_in.clone();
    let mut live_out: Vec<Bits> = (0..blocks.len()).map(|_| Bits::new(classes)).collect();
    let mut after: Vec<Bits> = (0..blocks.len()).map(|_| Bits::new(count)).collect();
    let mut before: Vec<Bits> = (0..blocks.len()).map(|_| Bits::new(count)).collect();
    loop {
        let mut changed = false;
        for b in (0..blocks.len()).rev() {
            for s in &successors[b] {
                changed |= live_out[b].union_with(&live_in[*s].clone());
                let mut reach = accessed[*s].clone();
                reach.union_with(&after[*s]);
                changed |= after[b].union_with(&reach);
            }
            let mut through = live_out[b].clone();
            for (mine, gone) in through.0.iter_mut().zip(&kill[b].0) {
                *mine &= !*gone;
            }
            changed |= live_in[b].union_with(&through);
        }
        for b in 0..blocks.len() {
            for p in &predecessors[b] {
                let mut reach = accessed[*p].clone();
                reach.union_with(&before[*p]);
                changed |= before[b].union_with(&reach);
            }
        }
        work += blocks.len();
        if !changed {
            break;
        }
        if work > BUDGET {
            return None;
        }
    }

    // Slots that are live together somewhere: two different things alive at once, each pointing
    // into slots. A class of addresses that may point into several slots (a block parameter fed by
    // the arms of a `match`) is one thing, so it does not make its slots live together; they are
    // alternatives, and sharing one storage satisfies it.
    let mut conflicts: Vec<Bits> = (0..count).map(|_| Bits::new(count)).collect();
    let class_slots: Vec<Vec<usize>> = class_points.iter().map(|p| p.members().collect()).collect();
    for b in 0..blocks.len() {
        // (start, end, the slots it points into)
        let mut live: Vec<(u32, u32, Vec<usize>)> = Vec::new();
        let mut here = Bits::new(classes);
        for class in events[b].keys() {
            here.insert(*class);
        }
        for class in 0..classes {
            if live_in[b].contains(class) && live_out[b].contains(class) {
                here.insert(class);
            }
        }
        for class in here.members() {
            let (lo, hi) = match events[b].get(&class) {
                Some(span) => (
                    if live_in[b].contains(class) {
                        0
                    } else {
                        span.first
                    },
                    if live_out[b].contains(class) {
                        u32::MAX
                    } else {
                        span.last
                    },
                ),
                None => (0, u32::MAX),
            };
            live.push((lo, hi, class_slots[class].clone()));
        }
        // A slot addressed more than once is live between its accesses on top of that.
        let mut kept = accessed[b].clone();
        for slot in 0..count {
            if before[b].contains(slot) && after[b].contains(slot) {
                kept.insert(slot);
            }
        }
        for slot in kept.members() {
            if addresses[slot] == 1 {
                continue;
            }
            let (lo, hi) = match slot_span[b].get(&slot) {
                Some((first, last)) => (
                    if before[b].contains(slot) { 0 } else { *first },
                    if after[b].contains(slot) {
                        u32::MAX
                    } else {
                        *last
                    },
                ),
                None => (0, u32::MAX),
            };
            live.push((lo, hi, vec![slot]));
        }
        live.sort();
        let mut active: Vec<(u32, usize)> = Vec::new();
        for (n, (lo, hi, slots)) in live.iter().enumerate() {
            active.retain(|(end, _)| *end >= *lo);
            for (_, other) in &active {
                for s in slots {
                    for t in &live[*other].2 {
                        if s != t {
                            conflicts[*s].insert(*t);
                            conflicts[*t].insert(*s);
                        }
                    }
                }
                work += slots.len() * live[*other].2.len();
            }
            active.push((*hi, n));
        }
        if work > BUDGET {
            return None;
        }
    }

    // Greedy colouring, widest slot first.
    let used: Vec<bool> = {
        let mut seen = Bits::new(count);
        for set in &accessed {
            seen.union_with(set);
        }
        (0..count).map(|slot| seen.contains(slot)).collect()
    };
    let mut order: Vec<usize> = (0..count).filter(|slot| used[*slot]).collect();
    order.sort_by_key(|slot| {
        let data = &func.sized_stack_slots[StackSlot::new(*slot)];
        (std::cmp::Reverse(data.size), *slot)
    });
    let mut groups: Vec<(Bits, Vec<usize>, bool)> = Vec::new();
    let mut group_of = vec![usize::MAX; count];
    for slot in order {
        let alone = pinned.contains(slot);
        let home = if alone {
            None
        } else {
            groups
                .iter()
                .position(|(taken, _, sealed)| !sealed && !taken.contains(slot))
        };
        let g = match home {
            Some(g) => g,
            None => {
                groups.push((Bits::new(count), Vec::new(), alone));
                groups.len() - 1
            }
        };
        groups[g].0.union_with(&conflicts[slot]);
        groups[g].1.push(slot);
        group_of[slot] = g;
    }
    if groups.len() == used.iter().filter(|u| **u).count() && used.iter().all(|u| *u) {
        return None;
    }

    // The new slots, and every `stack_addr` pointed at them.
    let mut slots: PrimaryMap<StackSlot, StackSlotData> = PrimaryMap::new();
    for (_, members, _) in &groups {
        let mut data = func.sized_stack_slots[StackSlot::new(members[0])].clone();
        for m in members {
            let other = &func.sized_stack_slots[StackSlot::new(*m)];
            data.size = data.size.max(other.size);
            data.align_shift = data.align_shift.max(other.align_shift);
        }
        slots.push(data);
    }
    let map: Vec<Option<StackSlot>> = (0..count)
        .map(|slot| (group_of[slot] != usize::MAX).then(|| StackSlot::new(group_of[slot])))
        .collect();
    for list in &insts {
        for inst in list {
            if let InstructionData::StackAddr { stack_slot, .. } = &mut func.dfg.insts[*inst] {
                *stack_slot = map[stack_slot.index()].expect("a stack_addr's slot is accessed");
            }
        }
    }
    func.sized_stack_slots = slots;
    Some(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift::prelude::*;
    use cranelift_codegen::ir::MemFlagsData;
    use cranelift_codegen::ir::{Function, UserFuncName};

    /// A function of one `i64` parameter, built by `body` from its entry block.
    fn function(body: impl FnOnce(&mut FunctionBuilder, Value)) -> Function {
        let mut func = Function::with_name_signature(UserFuncName::default(), {
            let mut sig = Signature::new(isa::CallConv::SystemV);
            sig.params.push(AbiParam::new(types::I64));
            sig.returns.push(AbiParam::new(types::I64));
            sig
        });
        let mut context = FunctionBuilderContext::new();
        {
            let mut builder = FunctionBuilder::new(&mut func, &mut context);
            let entry = builder.create_block();
            builder.append_block_params_for_function_params(entry);
            builder.switch_to_block(entry);
            builder.seal_block(entry);
            let param = builder.block_params(entry)[0];
            body(&mut builder, param);
            let isa = cranelift_native::builder()
                .expect("a host target")
                .finish(settings::Flags::new(settings::builder()))
                .expect("an isa");
            builder.finalize(isa.frontend_config());
        }
        func
    }

    fn slot(builder: &mut FunctionBuilder, size: u32) -> StackSlot {
        builder.create_sized_stack_slot(StackSlotData::new(
            cranelift_codegen::ir::StackSlotKind::ExplicitSlot,
            size,
            3,
        ))
    }

    /// Writes `n` through the slot's address and reads it back.
    fn touch(builder: &mut FunctionBuilder, slot: StackSlot, n: i64) -> Value {
        let address = builder.ins().stack_addr(types::I64, slot, 0);
        let value = builder.ins().iconst(types::I64, n);
        builder
            .ins()
            .store(MemFlagsData::trusted(), value, address, 0);
        builder
            .ins()
            .load(types::I64, MemFlagsData::trusted(), address, 0)
    }

    /// `brif c, a, b`, then `arm` run in each, both ending in a jump to a merge block holding
    /// `merge`, which is given the merge parameter.
    fn diamond(
        builder: &mut FunctionBuilder,
        condition: Value,
        arm: impl Fn(&mut FunctionBuilder, i64) -> Value,
        merge: impl FnOnce(&mut FunctionBuilder, Value),
    ) {
        let (a, b, m) = (
            builder.create_block(),
            builder.create_block(),
            builder.create_block(),
        );
        builder.append_block_param(m, types::I64);
        builder.ins().brif(condition, a, &[], b, &[]);
        for (block, n) in [(a, 1), (b, 2)] {
            builder.switch_to_block(block);
            builder.seal_block(block);
            let value = arm(builder, n);
            builder.ins().jump(m, &[BlockArg::Value(value)]);
        }
        builder.switch_to_block(m);
        builder.seal_block(m);
        let param = builder.block_params(m)[0];
        merge(builder, param);
    }

    #[test]
    fn temporaries_of_different_arms_share_a_slot() {
        let mut func = function(|builder, c| {
            diamond(
                builder,
                c,
                |builder, n| {
                    let s = slot(builder, 16);
                    touch(builder, s, n)
                },
                |builder, v| {
                    builder.ins().return_(&[v]);
                },
            );
        });
        assert_eq!(func.sized_stack_slots.len(), 2);
        let map = coalesce(&mut func).expect("the arms' slots merge");
        assert_eq!(func.sized_stack_slots.len(), 1);
        assert_eq!(map[0], map[1]);
    }

    #[test]
    fn the_merged_slot_takes_the_larger_size() {
        let mut func = function(|builder, c| {
            diamond(
                builder,
                c,
                |builder, n| {
                    let s = slot(builder, if n == 1 { 16 } else { 40 });
                    touch(builder, s, n)
                },
                |builder, v| {
                    builder.ins().return_(&[v]);
                },
            );
        });
        coalesce(&mut func).expect("merged");
        let merged = func.sized_stack_slots.values().next().unwrap();
        assert_eq!(merged.size, 40);
    }

    #[test]
    fn slots_used_in_turn_in_one_block_share() {
        let mut func = function(|builder, _| {
            let (a, b) = (slot(builder, 8), slot(builder, 8));
            let first = touch(builder, a, 1);
            let second = touch(builder, b, 2);
            let sum = builder.ins().iadd(first, second);
            builder.ins().return_(&[sum]);
        });
        coalesce(&mut func).expect("the second starts after the first is done");
        assert_eq!(func.sized_stack_slots.len(), 1);
    }

    #[test]
    fn slots_used_together_stay_apart() {
        let mut func = function(|builder, _| {
            let (a, b) = (slot(builder, 8), slot(builder, 8));
            let pa = builder.ins().stack_addr(types::I64, a, 0);
            let pb = builder.ins().stack_addr(types::I64, b, 0);
            let one = builder.ins().iconst(types::I64, 1);
            builder.ins().store(MemFlagsData::trusted(), one, pa, 0);
            builder.ins().store(MemFlagsData::trusted(), one, pb, 0);
            let x = builder
                .ins()
                .load(types::I64, MemFlagsData::trusted(), pa, 0);
            let y = builder
                .ins()
                .load(types::I64, MemFlagsData::trusted(), pb, 0);
            let sum = builder.ins().iadd(x, y);
            builder.ins().return_(&[sum]);
        });
        assert!(coalesce(&mut func).is_none());
        assert_eq!(func.sized_stack_slots.len(), 2);
    }

    #[test]
    fn results_that_reach_the_merge_stay_apart() {
        // Each arm hands the merge a pointer into its own slot, and the merge reads it.
        let mut func = function(|builder, c| {
            let (a, b, m) = (
                builder.create_block(),
                builder.create_block(),
                builder.create_block(),
            );
            builder.append_block_param(m, types::I64);
            builder.ins().brif(c, a, &[], b, &[]);
            for (block, n) in [(a, 1), (b, 2)] {
                builder.switch_to_block(block);
                builder.seal_block(block);
                let s = slot(builder, 16);
                touch(builder, s, n);
                let address = builder.ins().stack_addr(types::I64, s, 0);
                builder.ins().jump(m, &[BlockArg::Value(address)]);
            }
            builder.switch_to_block(m);
            builder.seal_block(m);
            let address = builder.block_params(m)[0];
            let value = builder
                .ins()
                .load(types::I64, MemFlagsData::trusted(), address, 0);
            builder.ins().return_(&[value]);
        });
        assert!(coalesce(&mut func).is_none());
        assert_eq!(func.sized_stack_slots.len(), 2);
    }

    #[test]
    fn a_slot_addressed_again_keeps_its_contents_across_others() {
        // `a` is written, `b` is used, then `a` is read through a fresh address, as a `mut`
        // binding is: `b` must not share it.
        let mut func = function(|builder, _| {
            let (a, b) = (slot(builder, 8), slot(builder, 8));
            let pa = builder.ins().stack_addr(types::I64, a, 0);
            let one = builder.ins().iconst(types::I64, 1);
            builder.ins().store(MemFlagsData::trusted(), one, pa, 0);
            let middle = touch(builder, b, 2);
            let again = builder.ins().stack_addr(types::I64, a, 0);
            let kept = builder
                .ins()
                .load(types::I64, MemFlagsData::trusted(), again, 0);
            let sum = builder.ins().iadd(middle, kept);
            builder.ins().return_(&[sum]);
        });
        assert!(coalesce(&mut func).is_none());
        assert_eq!(func.sized_stack_slots.len(), 2);
    }

    #[test]
    fn a_stored_address_pins_its_slot() {
        let mut func = function(|builder, c| {
            diamond(
                builder,
                c,
                |builder, n| {
                    let (s, holder) = (slot(builder, 16), slot(builder, 8));
                    let address = builder.ins().stack_addr(types::I64, s, 0);
                    let at = builder.ins().stack_addr(types::I64, holder, 0);
                    builder.ins().store(MemFlagsData::trusted(), address, at, 0);
                    touch(builder, s, n)
                },
                |builder, v| {
                    builder.ins().return_(&[v]);
                },
            );
        });
        // The two `holder`s are free to share; the two slots whose address was stored are not.
        assert_eq!(func.sized_stack_slots.len(), 4);
        coalesce(&mut func).expect("the holders merge");
        assert_eq!(func.sized_stack_slots.len(), 3);
    }

    #[test]
    fn the_two_addresses_a_select_chooses_between_stay_apart() {
        // `min(a, b)`: both operands are alive at the comparison, whichever the select picks.
        let mut func = function(|builder, c| {
            let (a, b) = (slot(builder, 24), slot(builder, 24));
            let (pa, pb) = (
                builder.ins().stack_addr(types::I64, a, 0),
                builder.ins().stack_addr(types::I64, b, 0),
            );
            let one = builder.ins().iconst(types::I64, 1);
            builder.ins().store(MemFlagsData::trusted(), one, pa, 0);
            builder.ins().store(MemFlagsData::trusted(), one, pb, 0);
            let chosen = builder.ins().select(c, pa, pb);
            let value = builder
                .ins()
                .load(types::I64, MemFlagsData::trusted(), chosen, 0);
            builder.ins().return_(&[value]);
        });
        assert!(coalesce(&mut func).is_none());
        assert_eq!(func.sized_stack_slots.len(), 2);
    }

    #[test]
    fn the_arms_of_a_match_that_merge_into_one_parameter_share_a_slot() {
        // Each arm builds its value in a slot addressed once and passes the address on.
        let mut func = function(|builder, c| {
            let (a, b, m) = (
                builder.create_block(),
                builder.create_block(),
                builder.create_block(),
            );
            builder.append_block_param(m, types::I64);
            builder.ins().brif(c, a, &[], b, &[]);
            for (block, n) in [(a, 1), (b, 2)] {
                builder.switch_to_block(block);
                builder.seal_block(block);
                let s = slot(builder, 16);
                let address = builder.ins().stack_addr(types::I64, s, 0);
                let value = builder.ins().iconst(types::I64, n);
                builder
                    .ins()
                    .store(MemFlagsData::trusted(), value, address, 0);
                builder.ins().jump(m, &[BlockArg::Value(address)]);
            }
            builder.switch_to_block(m);
            builder.seal_block(m);
            let address = builder.block_params(m)[0];
            let value = builder
                .ins()
                .load(types::I64, MemFlagsData::trusted(), address, 0);
            builder.ins().return_(&[value]);
        });
        coalesce(&mut func).expect("alternatives share");
        assert_eq!(func.sized_stack_slots.len(), 1);
    }

    #[test]
    fn a_slot_nothing_reads_is_dropped() {
        let mut func = function(|builder, _| {
            slot(builder, 64);
            let used = slot(builder, 8);
            let v = touch(builder, used, 3);
            builder.ins().return_(&[v]);
        });
        let map = coalesce(&mut func).expect("the unused slot goes");
        assert_eq!(func.sized_stack_slots.len(), 1);
        assert_eq!(map[0], None);
    }
}
