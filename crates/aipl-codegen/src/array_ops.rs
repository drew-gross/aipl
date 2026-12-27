// NOTE: plain `//` comments, not `//!` module docs, and no inner attributes:
// this file is `include!`d by the AOT runtime, which can carry neither.
//
// Operations on an array *block* (`array_layout`), written once for both
// runtimes. A block has no length — the value does (`arr24::ArrValue`) — so every
// function here takes the length of the array it is given, and says in its doc
// what the result's length is.
//
// The reference counting, the capacity and the allocation of a block are
// `buffer.rs`, which a `str`'s bytes share — a plain block is that buffer as it
// stands, and a drop block is one with two words of prefix. What differs between
// the two hosts comes in from the parent module:
//
// - `elem_rc(fn_ptr, at, count)`: run an element retain or release helper.
// - `aipl_array_with_cap`, which the set operations size their result with (the
//   AOT runtime counts calls to it).
//
// # Ownership
//
// The same protocol the runtimes have always had: a function that returns a block
// *consumes* its array argument's reference ("consumes `a`") and hands back one it
// owns. Elements the new block copies are retained through `retain_fn`.

use super::array_layout::*;
use super::buffer;

type DropFn = extern "C" fn(*const u8, i64);

fn is_static(a: *const u8) -> bool {
    unsafe { buffer::is_static(arr_untag(a)) }
}

/// The empty array standing in for a null block, which a few callers still hand
/// over for "nothing yet".
fn or_empty(a: *const u8) -> *const u8 {
    if a.is_null() {
        arr_inline_empty()
    } else {
        a
    }
}

/// The address of element `i` of the block `a`, `stride` bytes apart.
pub(crate) unsafe fn elem_ptr(a: *const u8, i: usize, stride: usize) -> *const u8 {
    unsafe { arr_untag(a).add(ARR_ELEMS_OFFSET + i * stride) }
}

/// Bit `i` of a bit-packed block.
pub(crate) unsafe fn bit_of(a: *const u8, i: usize) -> bool {
    unsafe { (*arr_untag(a).add(ARR_ELEMS_OFFSET + (i >> 3)) >> (i & 7)) & 1 != 0 }
}

/// Write bit `idx` of a bit-packed data region.
pub(crate) unsafe fn write_packed_bit(data: *mut u8, idx: usize, val: bool) {
    unsafe {
        let byte = data.add(idx >> 3);
        let mask = 1u8 << (idx & 7);
        if val {
            *byte |= mask;
        } else {
            *byte &= !mask;
        }
    }
}

/// Allocate a block with room for `cap` elements of `elem_size` bytes, refcount 1,
/// owning `init` elements (the caller fills them in). A nonzero `drop_fn` makes
/// it a drop block; zero, a plain one.
pub(crate) fn alloc_block(init: usize, cap: usize, drop_fn: i64, elem_size: i64) -> *const u8 {
    let cap_bytes = cap_bytes_for(elem_size, cap);
    unsafe {
        if drop_fn == 0 {
            return (buffer::alloc(0, cap_bytes) as usize | ARR_PLAIN_TAG) as *const u8;
        }
        let base = buffer::alloc(ARR_DROP_PREFIX, cap_bytes);
        core::ptr::write(base.sub(ARR_INIT_BACK) as *mut i64, init as i64);
        core::ptr::write(base.sub(ARR_DROPFN_BACK) as *mut i64, drop_fn);
        (base as usize | ARR_DROP_TAG) as *const u8
    }
}

/// Take a reference on the block `a` (a null block, the empty array and a static
/// block carry none to take).
pub(crate) fn retain(a: *const u8) {
    if a.is_null() {
        return;
    }
    unsafe { buffer::retain(arr_untag(a)) };
}

/// Release a reference on the block `a`; at zero, release the elements it owns
/// and free it.
pub(crate) fn release(a: *const u8) {
    if a.is_null() {
        return;
    }
    unsafe {
        if buffer::release(arr_untag(a)) {
            free_block(a);
        }
    }
}

/// Release a dead block's elements and free it.
unsafe fn free_block(a: *const u8) {
    unsafe {
        let repr = arr_repr(a);
        debug_assert!(
            matches!(repr, ArrRepr::Plain | ArrRepr::Drop | ArrRepr::Indexed),
            "freeing a block we do not own"
        );
        let drop_fn = block_drop_fn(a);
        if drop_fn != 0 {
            let f: DropFn = core::mem::transmute(drop_fn);
            f(arr_untag(a), block_init(a) as i64);
        }
        let index = block_index(a);
        if !index.is_null() {
            dict_index_free(index);
        }
        buffer::free(arr_untag(a), block_prefix_bytes(repr));
    }
}

/// `a` with room for `new_cap_bytes` of elements, the same block grown in
/// place when the allocator can and moved with its header and elements when it
/// cannot (no element is re-retained: the block is the one owner). `a` is uniquely
/// owned and not static.
fn grow(a: *const u8, new_cap_bytes: usize) -> *const u8 {
    unsafe {
        let base = buffer::grow(arr_untag(a), block_prefix_bytes(arr_repr(a)), new_cap_bytes);
        (base as usize | (a as usize & ARR_TAG_MASK)) as *const u8
    }
}

/// A unique plain block `a` of `len` elements, as the drop block its elements now
/// need: they were scalars when it was made (an untyped `[]`, a reservation
/// before the element type was known) and are about to be heap values. Moves the
/// elements, which own nothing yet.
fn into_drop_shape(a: *const u8, len: usize, cap_bytes: usize, drop_fn: i64) -> *const u8 {
    unsafe {
        // `cap_bytes` of capacity: byte-sized elements, so the count is the size.
        let moved = alloc_block(len, cap_bytes, drop_fn, 1);
        core::ptr::copy_nonoverlapping(
            arr_untag(a),
            arr_untag(moved) as *mut u8,
            block_cap_bytes(a).min(cap_bytes),
        );
        buffer::free(arr_untag(a), 0);
        moved
    }
}

/// A unique, owned block `a` of `len` elements as an indexed block: the same elements
/// under a prefix with a word for a hash index, which starts out as none. The elements
/// move, so none is retained or released, and the refcount is carried over as it is when a
/// block grows in place. `drop_fn` is what a plain block's elements are dropped with
/// (a drop block already records its own). Consumes `a`.
fn into_indexed_shape(a: *const u8, len: usize, drop_fn: i64) -> *const u8 {
    unsafe {
        let repr = arr_repr(a);
        let cap_bytes = block_cap_bytes(a);
        let recorded = if repr == ArrRepr::Plain {
            drop_fn
        } else {
            block_drop_fn(a)
        };
        let base = buffer::alloc(ARR_INDEXED_PREFIX, cap_bytes);
        core::ptr::write(base.sub(ARR_INIT_BACK) as *mut i64, len as i64);
        core::ptr::write(base.sub(ARR_DROPFN_BACK) as *mut i64, recorded);
        core::ptr::write(
            base.sub(ARR_INDEX_BACK) as *mut *mut u8,
            core::ptr::null_mut(),
        );
        core::ptr::copy_nonoverlapping(arr_untag(a), base, cap_bytes);
        *buffer::refcount(base) = *buffer::refcount(arr_untag(a));
        buffer::free(arr_untag(a), block_prefix_bytes(repr));
        (base as usize | ARR_INDEXED_TAG) as *const u8
    }
}

/// Copy-and-grow push (value semantics): a fresh block of `a`'s `len` elements
/// plus the element at `x`, then release `a`. Used when the array may be aliased.
/// `retain_fn` retains the copied elements (the new block co-owns them). Consumes
/// `a`; the result holds `len + 1`.
pub(crate) fn push(
    a: *const u8,
    len: usize,
    x: *const u8,
    drop_fn: i64,
    retain_fn: i64,
    elem_size: i64,
) -> *const u8 {
    let a = or_empty(a);
    let raw = alloc_block(len + 1, len + 1, drop_fn, elem_size);
    unsafe {
        let dst = arr_untag(raw) as *mut u8;
        if len > 0 {
            core::ptr::copy_nonoverlapping(arr_untag(a), dst, cap_bytes_for(elem_size, len));
            super::elem_rc(retain_fn, dst, len);
        }
        if elem_size == ELEM_BITPACKED {
            write_packed_bit(dst, len, core::ptr::read(x as *const i64) != 0);
        } else {
            let es = elem_stride(elem_size);
            let slot = dst.add(len * es);
            core::ptr::copy_nonoverlapping(x, slot, es);
            super::elem_rc(retain_fn, slot, 1);
        }
    }
    release(a);
    raw
}

/// In-place push for a uniquely owned array (codegen emits this only when its
/// static analysis proves the array is unaliased). Appends without copying when
/// there is spare capacity, else grows to a doubled capacity. A static block (a
/// literal, the empty array) cannot be written into and takes the copying push.
/// Consumes `a`; the result holds `len + 1`.
///
/// The refcount is deliberately *not* consulted beyond that. Static ownership —
/// an exclusive `mut` binding, an owned parameter — is what brought the caller
/// here, and inside a function a uniquely-owned block routinely reads two or
/// three: a `mut` parameter's slot and its entry track, the caller's reference
/// under the `set x = x.f(..)` writeback, all one owner's bookkeeping. Treating
/// those as sharing turned every such push into a copy and broke the accounting
/// around it. The one place a refcount above one *does* mean sharing is a call
/// boundary, and that is where it is checked: an owned parameter is made unique on
/// its way into `mut y = p` (`reserve`), as the in-place `map`/`filter` bodies
/// already do through `__arr_writable`.
pub(crate) fn push_mut(
    a: *const u8,
    len: usize,
    x: *const u8,
    drop_fn: i64,
    retain_fn: i64,
    elem_size: i64,
) -> *const u8 {
    let a = or_empty(a);
    if is_static(a) {
        return push(a, len, x, drop_fn, retain_fn, elem_size);
    }
    unsafe {
        if elem_size == ELEM_BITPACKED {
            // Bit-packed `bool[]`, in place: set bit `len`, growing the byte
            // capacity (doubling) only when the next bit needs a new byte.
            let cap_bytes = block_cap_bytes(a);
            let need = cap_bytes_for(ELEM_BITPACKED, len + 1);
            let a = if need <= cap_bytes {
                a
            } else {
                grow(a, need.max(cap_bytes * 2).max(1))
            };
            write_packed_bit(
                arr_untag(a) as *mut u8,
                len,
                core::ptr::read(x as *const i64) != 0,
            );
            return a;
        }
        let es = elem_stride(elem_size);
        let mut a = a;
        let cap_bytes = block_cap_bytes(a);
        // At capacity: grow to a doubled byte-capacity. The block moves with its
        // header and elements (refcounts unchanged), so no element is re-retained
        // and there is no old block to free — only the new element is retained.
        let grown_cap = if (len + 1) * es > cap_bytes {
            ((len + 1) * es).max(cap_bytes * 2)
        } else {
            cap_bytes
        };
        if drop_fn != 0 && arr_repr(a) == ArrRepr::Plain {
            // Its elements are heap values from here on, so it becomes a drop
            // block — at the grown capacity at once, rather than moved twice.
            a = into_drop_shape(a, len, grown_cap, drop_fn);
        } else if grown_cap != cap_bytes {
            a = grow(a, grown_cap);
        }
        let slot = (arr_untag(a) as *mut u8).add(len * es);
        core::ptr::copy_nonoverlapping(x, slot, es);
        super::elem_rc(retain_fn, slot, 1);
        // Keep the recorded count and drop helper in sync: an array reserved via
        // `aipl_array_with_cap` (or an empty `[]`) learns its element type here.
        set_block_init(a, len + 1);
        set_block_drop_fn(a, drop_fn);
        a
    }
}

/// Make `a` uniquely owned with room for `extra` more elements, so the appends an
/// array-literal spread emits afterwards are plain in-place writes. Two cases:
///
/// - refcount 1 (nothing else can observe the block): keep it. Already-large
///   enough capacity is returned untouched; otherwise grow to exactly what is
///   needed — the header and elements move with the block, so no element is
///   re-retained and there is no old block to free.
/// - shared (or static): allocate one right-sized block, copy the `len` elements
///   in and retain each (the source keeps its own refs), then release the input.
///
/// Either way the result has refcount 1 and capacity for `len + extra`, and still
/// holds `len` elements. Sizing is exact rather than doubling: the spread knows
/// its final length up front. Consumes `a`.
pub(crate) fn reserve(
    a: *const u8,
    len: usize,
    extra: i64,
    drop_fn: i64,
    retain_fn: i64,
    elem_size: i64,
) -> *const u8 {
    let a = or_empty(a);
    let want = len + extra.max(0) as usize;
    let need_bytes = cap_bytes_for(elem_size, want);
    unsafe {
        if buffer::is_unique(arr_untag(a)) {
            let mut a = a;
            let mut cap_bytes = block_cap_bytes(a);
            if drop_fn != 0 && arr_repr(a) == ArrRepr::Plain {
                a = into_drop_shape(a, len, cap_bytes.max(need_bytes), drop_fn);
                cap_bytes = block_cap_bytes(a);
            }
            if need_bytes > cap_bytes {
                a = grow(a, need_bytes);
            }
            set_block_drop_fn(a, drop_fn);
            return a;
        }
    }
    let raw = alloc_block(len, want.max(1), drop_fn, elem_size);
    unsafe {
        if len > 0 {
            let dst = arr_untag(raw) as *mut u8;
            core::ptr::copy_nonoverlapping(arr_untag(a), dst, cap_bytes_for(elem_size, len));
            super::elem_rc(retain_fn, dst, len);
        }
    }
    release(a);
    raw
}

// ---------- Sets ----------
//
// A set reuses the array block verbatim; only construction differs: elements are
// inserted deduplicated. Elements are i64/bool/char, `str`, or a struct or variant,
// which a compiled equality function (`eq_fn`) compares. Scalars compare by
// value (a bit-compare for a packed `bool`) and need no element drop/retain;
// `str` elements are compared by content, with the array's `str` drop/retain
// helpers recorded so the block frees/retains its strings like a `str[]`.

/// Whether the set `a` of `len` elements already contains the element at `x`.
/// `str_cmp != 0` compares `str` elements by content and carries their width (see
/// `str_cmp_width`); otherwise a bit-packed `bool` set (`elem_size == 0`) compares
/// unpacked bits and every other scalar set compares the 8-byte value. A non-zero
/// `eq_fn` is the address of a compiled `(element, element) -> 0/1` function that
/// compares two elements in place (a struct or variant element), and takes over.
pub(crate) fn set_contains(
    a: *const u8,
    len: usize,
    x: *const u8,
    elem_size: i64,
    str_cmp: i64,
    eq_fn: i64,
) -> bool {
    if len == 0 {
        return false;
    }
    unsafe {
        if eq_fn != 0 {
            let eq: extern "C" fn(i64, i64) -> i64 = core::mem::transmute(eq_fn as usize);
            (0..len).any(|i| eq(elem_ptr(a, i, elem_size as usize) as i64, x as i64) != 0)
        } else if str_cmp == super::str24::STR_SIZE as i64 {
            // Wide `str` elements: the element *is* the 24-byte value, so there
            // is no pointer to load — compare the values in place.
            let target = core::ptr::read(x as *const super::str24::Str);
            (0..len).any(|i| {
                let s = core::ptr::read(
                    elem_ptr(a, i, super::str24::STR_SIZE) as *const super::str24::Str
                );
                super::str24::eq(s, target)
            })
        } else if elem_size == ELEM_BITPACKED {
            let target = core::ptr::read(x as *const i64) != 0;
            (0..len).any(|i| bit_of(a, i) == target)
        } else {
            let stride = elem_size.max(8) as usize;
            let target = core::ptr::read(x as *const i64);
            (0..len).any(|i| core::ptr::read(elem_ptr(a, i, stride) as *const i64) == target)
        }
    }
}

/// The unordered set's `order` argument: append.
pub(crate) const SET_ORDER_NONE: i64 = 0;

/// Where the element at `x` goes in the ordered set `a` of `len` elements, or
/// `None` when an equal element is already there: the index of the first element
/// that should follow it. `order`'s sign is the direction (positive smallest
/// first, negative largest first) and its magnitude the word comparison: `1`
/// signed, `2` unsigned. A `str` element is compared by content regardless (the
/// runtime asks `str_cmp` for that), so it only carries the sign. Linear — an
/// ordered set is small and its insert shifts the tail anyway, so a binary search
/// would not change the cost class.
unsafe fn ordered_set_position(
    a: *const u8,
    len: usize,
    x: *const u8,
    elem_size: i64,
    str_cmp: i64,
    order: i64,
) -> Option<usize> {
    use core::cmp::Ordering;
    let width = elem_size.max(8) as usize;
    // `cmp(existing, new)` in the set's own direction: `Less` means the existing
    // element comes first.
    let cmp = |i: usize| -> Ordering {
        let ep = unsafe { elem_ptr(a, i, width) };
        let natural = if str_cmp == super::str24::STR_SIZE as i64 {
            let e = unsafe { core::ptr::read(ep as *const super::str24::Str) };
            let n = unsafe { core::ptr::read(x as *const super::str24::Str) };
            super::str24::cmp(e, n).cmp(&0)
        } else if order.abs() == 2 {
            let e = unsafe { core::ptr::read(ep as *const u64) };
            let n = unsafe { core::ptr::read(x as *const u64) };
            e.cmp(&n)
        } else {
            let e = unsafe { core::ptr::read(ep as *const i64) };
            let n = unsafe { core::ptr::read(x as *const i64) };
            e.cmp(&n)
        };
        if order < 0 {
            natural.reverse()
        } else {
            natural
        }
    };
    for i in 0..len {
        match cmp(i) {
            Ordering::Less => {}
            Ordering::Equal => return None,
            Ordering::Greater => return Some(i),
        }
    }
    Some(len)
}

/// Move the last of the `len` elements of `a` down to index `at`, shifting
/// `[at, len - 1)` up by one. Elements are plain bytes to this — an ordered set's
/// elements are words or wide `str` values, and moving a value moves its
/// ownership with it.
unsafe fn shift_last_to(a: *const u8, len: usize, at: usize, elem_size: i64) {
    let last = len - 1;
    if at >= last {
        return;
    }
    let width = elem_size.max(8) as usize;
    unsafe {
        let base = elem_ptr(a, at, width) as *mut u8;
        let mut moved = [0u8; 32];
        core::ptr::copy_nonoverlapping(elem_ptr(a, last, width), moved.as_mut_ptr(), width);
        core::ptr::copy(base, base.add(width), (last - at) * width);
        core::ptr::copy_nonoverlapping(moved.as_ptr(), base, width);
    }
}

/// Insert the element at `x` into `a` (a uniquely-owned set of `len` elements),
/// skipping it if already present. Returns the (possibly relocated) block and its
/// new length. For heap elements (`str`), `drop_fn`/`retain_fn` are the element
/// helpers so the block frees/retains its strings; for scalars they are 0.
///
/// `order` (see `SET_ORDER_NONE`) is what makes an ordered set: a non-zero order
/// keeps the block sorted, so the element is placed at its position and the tail
/// shifted up — an append followed by a move of the elements after it, so the
/// block grows exactly as an unordered insert does.
pub(crate) fn set_insert(
    a: *const u8,
    len: usize,
    x: *const u8,
    drop_fn: i64,
    retain_fn: i64,
    elem_size: i64,
    str_cmp: i64,
    order: i64,
    eq_fn: i64,
) -> (*const u8, usize) {
    if order == SET_ORDER_NONE {
        if set_contains(a, len, x, elem_size, str_cmp, eq_fn) {
            return (a, len);
        }
        return (push_mut(a, len, x, drop_fn, retain_fn, elem_size), len + 1);
    }
    let at = match unsafe { ordered_set_position(a, len, x, elem_size, str_cmp, order) } {
        None => return (a, len),
        Some(i) => i,
    };
    let grown = push_mut(a, len, x, drop_fn, retain_fn, elem_size);
    unsafe { shift_last_to(grown, len + 1, at, elem_size) };
    (grown, len + 1)
}

/// The address to hand [`set_insert`] for element `i` of `src`, and a one-word
/// scratch backing it.
///
/// Every element wider than a word — a wide `str` among them — must be passed *in
/// place*: copying it into a local `i64` first keeps only its first word, which is
/// then read back as a whole value. Only the bit-packed `bool` case has no address
/// to give (its element is one bit), so that one is materialized into the scratch
/// and its address returned.
unsafe fn set_elem_ptr(
    src: *const u8,
    i: usize,
    elem_size: i64,
    eq_fn: i64,
    scratch: &mut i64,
) -> *const u8 {
    if elem_size == ELEM_BITPACKED {
        *scratch = i64::from(unsafe { bit_of(src, i) });
        return scratch as *const i64 as *const u8;
    }
    // A struct or variant element is stored at its own width, which a word is not
    // a lower bound on.
    let stride = if eq_fn != 0 {
        elem_size
    } else {
        elem_size.max(8)
    };
    unsafe { elem_ptr(src, i, stride as usize) }
}

/// `a.union(b)` (copy): a fresh set with every distinct element of `a` then `b`,
/// and its length. Borrows both inputs, which the caller releases. Inserted
/// elements are retained by [`set_insert`], so they outlive the inputs' release.
pub(crate) fn set_union(
    a: *const u8,
    a_len: usize,
    b: *const u8,
    b_len: usize,
    drop_fn: i64,
    retain_fn: i64,
    elem_size: i64,
    str_cmp: i64,
    order: i64,
    eq_fn: i64,
) -> (*const u8, usize) {
    // Pre-size to the upper bound (|a| + |b|) so the insert loop never reallocs.
    let mut dest = super::aipl_array_with_cap((a_len + b_len) as i64, drop_fn, elem_size);
    let mut len = 0usize;
    for (src, n) in [(a, a_len), (b, b_len)] {
        for i in 0..n {
            let mut scratch = 0i64;
            let vp = unsafe { set_elem_ptr(src, i, elem_size, eq_fn, &mut scratch) };
            (dest, len) = set_insert(
                dest, len, vp, drop_fn, retain_fn, elem_size, str_cmp, order, eq_fn,
            );
        }
    }
    (dest, len)
}

/// `set a = a.union(b)` for an exclusive `a` of `a_len` elements: extend `a` in
/// place with `b`'s distinct elements (reusing `a`'s allocation) and return the
/// (possibly relocated) block and its length. Borrows `b`; `a` is reused, not
/// released.
pub(crate) fn set_union_mut(
    a: *const u8,
    a_len: usize,
    b: *const u8,
    b_len: usize,
    drop_fn: i64,
    retain_fn: i64,
    elem_size: i64,
    str_cmp: i64,
    order: i64,
    eq_fn: i64,
) -> (*const u8, usize) {
    let (mut a, mut len) = (a, a_len);
    for i in 0..b_len {
        let mut scratch = 0i64;
        let vp = unsafe { set_elem_ptr(b, i, elem_size, eq_fn, &mut scratch) };
        (a, len) = set_insert(
            a, len, vp, drop_fn, retain_fn, elem_size, str_cmp, order, eq_fn,
        );
    }
    (a, len)
}

// ---------- Dicts ----------
//
// A dict is an array block of `[key][value]` pairs, `pair_size` bytes each, in the order
// they were first inserted.
//
// A dict with few pairs is searched by looking at each. One with
// `DICT_INDEX_MIN_PAIRS` or more is an *indexed* block (`array_layout`): it keeps the
// address of a hash index beside its pairs, so a lookup, an insert and a membership test
// cost one probe rather than a scan. The index is a cache of the pairs and never the
// owner of anything: dropping it loses no data, so it is built where a dict is built (an
// insert into one that has none) and dropped wherever a block is copied (a copy is an
// ordinary block with no index, and the first insert into it builds one).
//
// The index records `count`, the number of pairs it covers, and is used only while that is
// the length of the dict asked about: anything that changes the pairs without maintaining
// the index leaves it stale, and a stale index is a scan, never a wrong answer.

/// Pairs at which a dict gets an index. Below it a scan is cheaper than a hash and
/// a probe, and a small dict allocates nothing besides its pairs.
const DICT_INDEX_MIN_PAIRS: usize = 16;

/// The byte width of a dict key, which is also the offset of its value: a pair
/// is `[key][value]` laid out back to back. `str_cmp` carries the width for a
/// `str` key (see `str_cmp_width`) precisely so this is answerable without a
/// second argument; every other key is one word.
fn dict_key_width(str_cmp: i64) -> usize {
    if str_cmp != 0 {
        str_cmp as usize
    } else {
        8
    }
}

/// Whether the keys of a dict are `str` values, compared by content.
fn dict_keys_are_str(str_cmp: i64) -> bool {
    str_cmp == super::str24::STR_SIZE as i64
}

/// Whether the key at `at` equals the key at `want`, as dict keys of this kind compare.
unsafe fn dict_key_eq(at: *const u8, want: *const u8, str_cmp: i64) -> bool {
    unsafe {
        if dict_keys_are_str(str_cmp) {
            super::str24::eq(
                core::ptr::read(at as *const super::str24::Str),
                core::ptr::read(want as *const super::str24::Str),
            )
        } else {
            core::ptr::read(at as *const i64) == core::ptr::read(want as *const i64)
        }
    }
}

/// Index of the pair in the dict `a` of `len` pairs whose key matches the key at
/// `pair_ptr`, or -1, found by looking at every pair. Keys compare by `str_cmp`: a
/// 24-byte value compare for a `str` key, else the raw 8-byte value.
unsafe fn dict_scan(
    a: *const u8,
    len: usize,
    pair_ptr: *const u8,
    pair_size: i64,
    str_cmp: i64,
) -> i64 {
    let stride = pair_size as usize;
    for i in 0..len {
        if unsafe { dict_key_eq(elem_ptr(a, i, stride), pair_ptr, str_cmp) } {
            return i as i64;
        }
    }
    -1
}

// The hash index. One allocation, `[slots][count][entry; slots]`, with `slots` a power of
// two of at least twice the pairs it covers so a probe always ends. An entry is zero when
// empty, else `[hash tag: 32 bits][pair index + 1: 32 bits]`: the tag is the top half of
// the key's mixed hash, which is both the place to start probing (its low bits) and what a
// rehash reads, so growing the table never reads a key; and a probe compares a pair's key
// only when its tag matches.

const DICT_INDEX_HEADER: usize = 16;

/// A finalizer over the key's own hash, so that the tag's bits all depend on all of the
/// key's (a word key hashes to itself, and a run of consecutive ones must not probe as one).
fn dict_hash_mix(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// The mixed hash of the key at `key`.
unsafe fn dict_hash(key: *const u8, str_cmp: i64) -> u64 {
    unsafe {
        let raw = if dict_keys_are_str(str_cmp) {
            super::str24::hash(core::ptr::read(key as *const super::str24::Str)) as u64
        } else {
            core::ptr::read(key as *const i64) as u64
        };
        dict_hash_mix(raw)
    }
}

fn dict_hash_tag(hash: u64) -> u32 {
    (hash >> 32) as u32
}

unsafe fn dict_index_slots(index: *const u8) -> usize {
    unsafe { *(index as *const usize) }
}

/// The number of pairs the index covers.
unsafe fn dict_index_count(index: *const u8) -> usize {
    unsafe { *(index as *const usize).add(1) }
}

unsafe fn dict_index_table(index: *const u8) -> *mut u64 {
    unsafe { index.add(DICT_INDEX_HEADER) as *mut u64 }
}

/// How many slots an index over `pairs` pairs has: a power of two, at least twice as many.
fn dict_index_slots_for(pairs: usize) -> usize {
    (pairs * 2 + 2).next_power_of_two().max(32)
}

/// An empty index of `slots` slots.
fn dict_index_alloc(slots: usize) -> *mut u8 {
    unsafe {
        let bytes = DICT_INDEX_HEADER + slots * 8;
        let index = super::rt_alloc(bytes) as *mut u8;
        assert!(!index.is_null(), "out of memory");
        core::ptr::write_bytes(index, 0, bytes);
        *(index as *mut usize) = slots;
        index
    }
}

fn dict_index_free(index: *mut u8) {
    unsafe { super::rt_free(index as *mut _) }
}

/// Record pair `at` under `tag` in an index with room for it.
unsafe fn dict_index_put(index: *mut u8, tag: u32, at: usize) {
    unsafe {
        let mask = dict_index_slots(index) - 1;
        let table = dict_index_table(index);
        let mut slot = tag as usize & mask;
        while *table.add(slot) != 0 {
            slot = (slot + 1) & mask;
        }
        *table.add(slot) = ((tag as u64) << 32) | (at as u64 + 1);
        *(index as *mut usize).add(1) += 1;
    }
}

/// Index of the pair whose key matches the key at `want` (hashing to `hash`), or -1, found
/// by probing the index `index` of the dict `a`.
unsafe fn dict_index_find(
    index: *const u8,
    a: *const u8,
    want: *const u8,
    hash: u64,
    pair_size: i64,
    str_cmp: i64,
) -> i64 {
    unsafe {
        let mask = dict_index_slots(index) - 1;
        let table = dict_index_table(index);
        let tag = dict_hash_tag(hash);
        let mut slot = tag as usize & mask;
        loop {
            let entry = *table.add(slot);
            if entry == 0 {
                return -1;
            }
            if (entry >> 32) as u32 == tag {
                let at = (entry as u32 - 1) as usize;
                if dict_key_eq(elem_ptr(a, at, pair_size as usize), want, str_cmp) {
                    return at as i64;
                }
            }
            slot = (slot + 1) & mask;
        }
    }
}

/// Give the indexed block `a` of `len` pairs an index over all of them, in place of any
/// it had.
unsafe fn dict_index_build(a: *const u8, len: usize, pair_size: i64, str_cmp: i64) {
    unsafe {
        assert!(
            len < u32::MAX as usize,
            "a dict of {len} pairs is too large to index"
        );
        let old = block_index(a);
        if !old.is_null() {
            dict_index_free(old);
        }
        let index = dict_index_alloc(dict_index_slots_for(len));
        for at in 0..len {
            let hash = dict_hash(elem_ptr(a, at, pair_size as usize), str_cmp);
            dict_index_put(index, dict_hash_tag(hash), at);
        }
        set_block_index(a, index);
    }
}

/// A pair's index and, when the dict's index answered, the hash of the key asked about
/// (so an insert does not hash it twice).
struct Located {
    at: i64,
    hash: Option<u64>,
}

/// Where the key at `want` is in the dict `a` of `len` pairs: through its index while it
/// covers exactly these pairs, else by a scan.
unsafe fn dict_locate(
    a: *const u8,
    len: usize,
    want: *const u8,
    pair_size: i64,
    str_cmp: i64,
) -> Located {
    unsafe {
        let index = block_index(a);
        if !index.is_null() && dict_index_count(index) == len {
            let hash = dict_hash(want, str_cmp);
            let at = dict_index_find(index, a, want, hash, pair_size, str_cmp);
            return Located {
                at,
                hash: Some(hash),
            };
        }
        Located {
            at: dict_scan(a, len, want, pair_size, str_cmp),
            hash: None,
        }
    }
}

/// `a`, the dict that has just taken its `len`th pair (at `len - 1`) by an append, with its
/// index kept up to date: a covering index grows by one entry (and is rebuilt twice as large
/// when it would pass half full); a stale one is rebuilt; and a dict that has reached
/// `min_pairs` without one becomes an indexed block with one built.
/// `hash` is the new key's, when the lookup that preceded the append computed it.
unsafe fn dict_index_after_append(
    min_pairs: usize,
    a: *const u8,
    len: usize,
    hash: Option<u64>,
    drop_fn: i64,
    pair_size: i64,
    str_cmp: i64,
) -> *const u8 {
    unsafe {
        let index = block_index(a);
        if !index.is_null() {
            if dict_index_count(index) == len - 1 && len * 2 <= dict_index_slots(index) {
                let hash = hash.unwrap_or_else(|| {
                    dict_hash(elem_ptr(a, len - 1, pair_size as usize), str_cmp)
                });
                dict_index_put(index, dict_hash_tag(hash), len - 1);
            } else {
                dict_index_build(a, len, pair_size, str_cmp);
            }
            return a;
        }
        if len < min_pairs {
            return a;
        }
        let a = if arr_repr(a) == ArrRepr::Indexed {
            a
        } else {
            into_indexed_shape(a, len, drop_fn)
        };
        dict_index_build(a, len, pair_size, str_cmp);
        a
    }
}

/// Insert (or, on a duplicate key, replace) the `[key][value]` pair at `pair_ptr`
/// into the uniquely-owned dict `a` of `len` pairs. `drop_fn`/`retain_fn` are the
/// pair helpers (they release/retain a pair's key *and* value). On a key
/// collision the whole existing pair is released and the new one stored in its
/// place (last-binding-wins); otherwise the pair is appended. Returns the
/// (possibly relocated) block and its length. The stored pair is retained, so the
/// caller keeps its originals.
pub(crate) fn dict_insert(
    a: *const u8,
    len: usize,
    pair_ptr: *const u8,
    drop_fn: i64,
    retain_fn: i64,
    pair_size: i64,
    str_cmp: i64,
) -> (*const u8, usize) {
    dict_insert_indexing_from(
        DICT_INDEX_MIN_PAIRS,
        a,
        len,
        pair_ptr,
        drop_fn,
        retain_fn,
        pair_size,
        str_cmp,
    )
}

/// [`dict_insert`] for a dict that gets an index at `min_pairs` pairs. The tests use a
/// small one, to reach an index without building a large dict.
pub(crate) fn dict_insert_indexing_from(
    min_pairs: usize,
    a: *const u8,
    len: usize,
    pair_ptr: *const u8,
    drop_fn: i64,
    retain_fn: i64,
    pair_size: i64,
    str_cmp: i64,
) -> (*const u8, usize) {
    let found = unsafe { dict_locate(a, len, pair_ptr, pair_size, str_cmp) };
    if found.at >= 0 {
        // The key is unchanged, so the index (which holds nothing else of the pair) is too.
        let stride = pair_size as usize;
        unsafe {
            let slot = elem_ptr(a, found.at as usize, stride) as *mut u8;
            super::elem_rc(drop_fn, slot, 1); // release the old key+value
            core::ptr::copy_nonoverlapping(pair_ptr, slot, stride);
            super::elem_rc(retain_fn, slot, 1); // co-own the new key+value
        }
        return (a, len);
    }
    let grown = push_mut(a, len, pair_ptr, drop_fn, retain_fn, pair_size);
    let grown = unsafe {
        dict_index_after_append(
            min_pairs,
            grown,
            len + 1,
            found.hash,
            drop_fn,
            pair_size,
            str_cmp,
        )
    };
    (grown, len + 1)
}

/// Remove `key_ptr`'s pair from the dict `a` of `len` pairs, which `reserve` has
/// already made uniquely owned — so this writes in place.
///
/// The removed pair's key and value are released, and the pairs after it shift
/// down one so the survivors keep the order they were inserted in. Order-
/// preserving rather than swap-with-last: nothing *promises* a dict's order, but
/// it is what iterating one hands back, so a removal that quietly permuted the
/// rest would be a surprise for one saved move. The index of a dict whose pairs
/// moved is rebuilt, which costs what the move did.
///
/// Returns whether a pair was removed (the dict then holds `len - 1`); when the
/// key was absent nothing is touched.
pub(crate) fn dict_remove(
    a: *const u8,
    len: usize,
    key_ptr: *const u8,
    drop_fn: i64,
    pair_size: i64,
    str_cmp: i64,
) -> bool {
    unsafe {
        let idx = dict_locate(a, len, key_ptr, pair_size, str_cmp).at;
        if idx < 0 {
            return false;
        }
        let idx = idx as usize;
        let stride = pair_size as usize;
        let slot = elem_ptr(a, idx, stride) as *mut u8;
        super::elem_rc(drop_fn, slot, 1);
        // The regions overlap when anything follows the hole, so `copy`
        // (`memmove`) rather than `copy_nonoverlapping`.
        let moved = len - idx - 1;
        if moved > 0 {
            core::ptr::copy(elem_ptr(a, idx + 1, stride), slot, moved * stride);
        }
        set_block_init(a, len - 1);
        if !block_index(a).is_null() {
            dict_index_build(a, len - 1, pair_size, str_cmp);
        }
        true
    }
}

/// Look up `key_ptr` in the dict `a` of `len` pairs: a pointer to the matching
/// pair's value slot (its bytes are read/retained by the caller), or null if
/// absent.
pub(crate) fn dict_get(
    a: *const u8,
    len: usize,
    key_ptr: *const u8,
    pair_size: i64,
    str_cmp: i64,
) -> *const u8 {
    let idx = unsafe { dict_locate(a, len, key_ptr, pair_size, str_cmp).at };
    if idx < 0 {
        return core::ptr::null();
    }
    // The key occupies the first `dict_key_width` bytes of the pair; the value
    // follows immediately.
    unsafe { elem_ptr(a, idx as usize, pair_size as usize).add(dict_key_width(str_cmp)) }
}

/// Whether `key_ptr` is a key of the dict `a` of `len` pairs.
pub(crate) fn dict_contains_key(
    a: *const u8,
    len: usize,
    key_ptr: *const u8,
    pair_size: i64,
    str_cmp: i64,
) -> bool {
    unsafe { dict_locate(a, len, key_ptr, pair_size, str_cmp).at >= 0 }
}

#[cfg(test)]
mod dict_index_tests {
    use super::super::str24::{self, Str, STR_SIZE};
    use super::*;
    use std::collections::HashMap;

    /// Pairs at which these tests' dicts get an index: small, so that a dict of a few dozen
    /// pairs reaches one.
    const FROM: usize = 4;

    /// A deterministic stream of keys that are spread out and collide in no obvious way.
    fn keys(n: usize) -> Vec<i64> {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x % 1000) as i64
            })
            .collect()
    }

    /// Bind `key` to `value` in the word-keyed dict `a` of `len` pairs.
    fn bind(a: *const u8, len: usize, key: i64, value: i64) -> (*const u8, usize) {
        let pair = [key, value];
        dict_insert_indexing_from(FROM, a, len, pair.as_ptr() as *const u8, 0, 0, 16, 0)
    }

    /// What the dict `a` of `len` word-keyed pairs binds `key` to.
    fn lookup(a: *const u8, len: usize, key: i64) -> Option<i64> {
        let want = [key];
        let found = dict_get(a, len, want.as_ptr() as *const u8, 16, 0);
        (!found.is_null()).then(|| unsafe { core::ptr::read(found as *const i64) })
    }

    /// The pairs of `a` in the order they are stored.
    fn pairs(a: *const u8, len: usize) -> Vec<(i64, i64)> {
        (0..len)
            .map(|i| unsafe {
                let p = elem_ptr(a, i, 16) as *const i64;
                (core::ptr::read(p), core::ptr::read(p.add(1)))
            })
            .collect()
    }

    fn empty_dict() -> *const u8 {
        alloc_block(0, 1, 0, 16)
    }

    /// The order the model keeps: first insertion, with a rebinding keeping its place.
    fn bind_in_model(model: &mut Vec<(i64, i64)>, key: i64, value: i64) {
        match model.iter_mut().find(|(k, _)| *k == key) {
            Some(pair) => pair.1 = value,
            None => model.push((key, value)),
        }
    }

    #[test]
    fn a_dict_is_indexed_once_it_reaches_the_threshold_and_agrees_with_a_model() {
        let (mut a, mut len) = (empty_dict(), 0);
        let mut model = Vec::new();
        for (n, key) in keys(3000).into_iter().enumerate() {
            (a, len) = bind(a, len, key, n as i64);
            bind_in_model(&mut model, key, n as i64);
            assert_eq!(len, model.len());
            if len < FROM {
                assert!(
                    arr_repr(a) != ArrRepr::Indexed,
                    "{len} pairs is below the threshold"
                );
            }
        }
        assert!(arr_repr(a) == ArrRepr::Indexed);
        assert_eq!(pairs(a, len), model);
        let bound: HashMap<i64, i64> = model.iter().copied().collect();
        for key in -50..1050 {
            assert_eq!(lookup(a, len, key), bound.get(&key).copied(), "key {key}");
            let want = [key];
            assert_eq!(
                dict_contains_key(a, len, want.as_ptr() as *const u8, 16, 0),
                bound.contains_key(&key)
            );
        }
        release(a);
    }

    #[test]
    fn removing_keeps_the_order_and_the_index_answers() {
        let (mut a, mut len) = (empty_dict(), 0);
        let mut model = Vec::new();
        for (n, key) in keys(400).into_iter().enumerate() {
            (a, len) = bind(a, len, key, n as i64);
            bind_in_model(&mut model, key, n as i64);
        }
        assert!(arr_repr(a) == ArrRepr::Indexed);
        // Every third key, then some that are not there.
        let doomed: Vec<i64> = model.iter().map(|(k, _)| *k).step_by(3).collect();
        for key in doomed.iter().copied().chain([-1, 5000]) {
            let want = [key];
            let removed = dict_remove(a, len, want.as_ptr() as *const u8, 0, 16, 0);
            assert_eq!(removed, model.iter().any(|(k, _)| *k == key));
            if removed {
                len -= 1;
                model.retain(|(k, _)| *k != key);
            }
        }
        assert_eq!(pairs(a, len), model);
        let bound: HashMap<i64, i64> = model.iter().copied().collect();
        for key in 0..1000 {
            assert_eq!(lookup(a, len, key), bound.get(&key).copied(), "key {key}");
        }
        // A removed key comes back at the end.
        (a, len) = bind(a, len, doomed[0], -7);
        bind_in_model(&mut model, doomed[0], -7);
        assert_eq!(pairs(a, len), model);
        assert_eq!(lookup(a, len, doomed[0]), Some(-7));
        release(a);
    }

    #[test]
    fn a_copy_of_an_indexed_dict_is_an_ordinary_block_that_gets_its_own_index() {
        let (mut a, mut len) = (empty_dict(), 0);
        for (n, key) in keys(200).into_iter().enumerate() {
            (a, len) = bind(a, len, key, n as i64);
        }
        assert!(arr_repr(a) == ArrRepr::Indexed);
        // A second reference, as a shared dict has: `reserve` then copies.
        retain(a);
        let copy = reserve(a, len, 0, 0, 0, 16);
        assert!(arr_untag(copy) != arr_untag(a));
        assert!(
            arr_repr(copy) != ArrRepr::Indexed,
            "the copy carries no index"
        );
        assert_eq!(pairs(copy, len), pairs(a, len));
        for key in 0..1000 {
            assert_eq!(lookup(copy, len, key), lookup(a, len, key), "key {key}");
        }
        // Binding into the copy builds an index for it, and leaves the original alone.
        let (copy, copy_len) = bind(copy, len, 5000, 1);
        assert!(arr_repr(copy) == ArrRepr::Indexed);
        assert_eq!(lookup(copy, copy_len, 5000), Some(1));
        assert_eq!(lookup(a, len, 5000), None);
        release(copy);
        release(a);
    }

    #[test]
    fn an_index_that_does_not_cover_the_dict_is_not_used() {
        let (mut a, mut len) = (empty_dict(), 0);
        for key in 0..40 {
            (a, len) = bind(a, len, key, key * 10);
        }
        assert!(arr_repr(a) == ArrRepr::Indexed);
        // A pair appended without the dict operations leaves the index a pair behind.
        let extra = [777i64, 1];
        a = push_mut(a, len, extra.as_ptr() as *const u8, 0, 0, 16);
        len += 1;
        assert_eq!(
            lookup(a, len, 777),
            Some(1),
            "found by the scan the stale index falls back to"
        );
        // The next binding rebuilds it.
        (a, len) = bind(a, len, 778, 2);
        assert_eq!(lookup(a, len, 777), Some(1));
        assert_eq!(lookup(a, len, 778), Some(2));
        assert_eq!(lookup(a, len, 39), Some(390));
        release(a);
    }

    #[test]
    fn string_keys_hash_by_content_whatever_their_representation() {
        const PAIR: i64 = (STR_SIZE + 8) as i64;
        let key_of = |text: &str| -> [u64; 4] {
            let mut pair = [0u64; 4];
            unsafe {
                core::ptr::write(
                    pair.as_mut_ptr() as *mut Str,
                    str24::from_bytes(text.as_bytes()),
                )
            };
            pair
        };
        let (mut a, mut len) = (alloc_block(0, 1, 0, PAIR), 0usize);
        let names: Vec<String> = (0..300)
            .map(|n| {
                // Short ones are inline, long ones are on the heap.
                if n % 2 == 0 {
                    format!("k{n}")
                } else {
                    format!("a longer key, which is not inline, number {n}")
                }
            })
            .collect();
        for (n, name) in names.iter().enumerate() {
            let mut pair = key_of(name);
            pair[3] = n as u64;
            (a, len) = dict_insert_indexing_from(
                FROM,
                a,
                len,
                pair.as_ptr() as *const u8,
                0,
                0,
                PAIR,
                STR_SIZE as i64,
            );
        }
        assert_eq!(len, names.len());
        assert!(arr_repr(a) == ArrRepr::Indexed);
        fn find(a: *const u8, len: usize, key: Str) -> Option<u64> {
            let mut want = [0u64; 4];
            unsafe { core::ptr::write(want.as_mut_ptr() as *mut Str, key) };
            let found = dict_get(a, len, want.as_ptr() as *const u8, PAIR, STR_SIZE as i64);
            (!found.is_null()).then(|| unsafe { core::ptr::read(found as *const u64) })
        }
        for (n, name) in names.iter().enumerate() {
            assert_eq!(
                find(a, len, str24::from_bytes(name.as_bytes())),
                Some(n as u64),
                "{name}"
            );
            // The same text joined from two pieces is a rope, and is the same key.
            let (head, tail) = name.as_bytes().split_at(name.len() / 2);
            let rope = str24::concat(str24::from_bytes(head), str24::from_bytes(tail));
            assert_eq!(find(a, len, rope), Some(n as u64), "{name} as a rope");
        }
        assert_eq!(find(a, len, str24::from_bytes(b"k1")), None);
        assert_eq!(find(a, len, str24::from_bytes(b"")), None);
        // Rebinding a key replaces its value in place.
        let mut again = key_of(&names[7]);
        again[3] = 999;
        (a, len) = dict_insert_indexing_from(
            FROM,
            a,
            len,
            again.as_ptr() as *const u8,
            0,
            0,
            PAIR,
            STR_SIZE as i64,
        );
        assert_eq!(len, names.len());
        assert_eq!(
            find(a, len, str24::from_bytes(names[7].as_bytes())),
            Some(999)
        );
        release(a);
    }
}
