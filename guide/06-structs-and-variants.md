# Structs and variants

A *struct* is several values held together, each under a name. A *variant* is one of several shapes, each of which may carry values of its own. Between them they cover nearly every way a program models what it is about.

## Structs

```aipl
struct Point { x: i64, y: i64 = 0 }

fn origin() -> Point { x: 0 }

fn distance_squared(Point { x, y }) -> i64 { x * x + y * y }.test({
    assert(origin() == Point { x: 0, y: 0 });
    assert(distance_squared(Point { x: 3, y: 4 }) == 25);
})
```

A field can have a default (`y: i64 = 0`), and a literal that leaves such a field out gets it. A function whose body is a struct literal of its own return type writes just the fields, as `origin` does, rather than naming the type twice.

Reading a field is `p.x`. Structs compare by value: two `Point`s are equal when every field is. A function that reads only some fields of a struct names them in its parameter list, as `distance_squared` does with `Point { x, y }`, and the struct itself never needs a name.

### Making a changed copy

A value is never changed behind your back, so "the same point but with a new `x`" is a new struct. `..` copies every field you do not name from an existing one, and it comes first:

```aipl
struct Window { title: str, width: i64, height: i64, visible: bool }

fn resized(w: Window, width: i64) -> Window { ..w, width }.test({
    let before = Window { title: "main", width: 80, height: 24, visible: true };
    assert(resized(before, 120).height == 24);
    assert(before.width == 80);
})
```

Both sides have to be the same struct: a spread cannot copy fields from some other struct that happens to have the same field names. It earns its place on structs with many fields. For two fields out of two, writing them out says more.

### Taking a struct apart

A `let` or a parameter can name the fields it reads, and ignore the rest, and a field can be renamed as it is taken:

```aipl
struct Window { title: str, width: i64, height: i64, visible: bool }

fn total_pixels(Window { width as w, height }) -> i64 { w * height }.test({
    assert(total_pixels(Window { title: "t", width: 4, height: 3, visible: false }) == 12);
})
```

## Variants

A variant lists its cases. A case can carry nothing, a position-ordered payload, or a payload whose slots have names:

```aipl
variant Shape = Circle(r: i64) | Rect(w: i64, h: i64) | Dot

fn area(shape: Shape) -> i64 {
    match (shape) {
        Circle(r) => 3 * r * r,
        Rect(w, h) => w * h,
        Dot => 0,
    }
}.test({
    assert(area(Circle(2)) == 12);
    assert(area(Rect(3, 4)) == 12);
    assert(area(Dot) == 0);
})
```

A case is built by calling its name, and a `match` takes it apart again: [Pattern matching](guide-pattern-matching.html) is the whole story. The compiler checks that a `match` covers every case, so adding `Triangle` to `Shape` makes every `match` over it a compile error until it says what to do.

Cases are values of the variant's type, and a case is also a type of its own: a `Circle` has a field `r`, so a list of them can be read with `$r`.

```aipl
variant Shape = Circle(r: i64) | Rect(w: i64, h: i64) | Dot

fn radii(shapes: Shape[]) -> i64[] { shapes.collect_arms::<Circle>()$r }.test({
    assert(radii([Circle(1), Dot, Circle(5), Rect(1, 1)]) == [1, 5]);
})
```

A case written as a type argument picks a case without constructing it: `shape.is_case::<Circle>()` asks whether it is one, `shape.as_case::<Circle>()` gives a `Circle?`, and `shapes.collect_arms::<Circle>()` keeps the circles and discards the rest.

### Variants can contain themselves

A variant (or a struct) may mention its own type, which is how lists and trees are written. The compiler handles the memory:

```aipl
variant Tree = Leaf | Node(left: Tree, value: i64, right: Tree)

fn total(tree: Tree) -> i64 {
    match (tree) {
        Leaf => 0,
        Node(left, value, right) => total(left) + value + total(right),
    }
}.test({
    assert(total(Node(Node(Leaf, 1, Leaf), 2, Node(Leaf, 3, Leaf))) == 6);
})
```

## Generic structs and variants

A type can take type parameters, written after its name, and each use says what they are:

```aipl
struct Pair<A, B> { first: A, second: B }

fn swapped<A: any, B: any>(p: Pair<A, B>) -> Pair<B, A> { first: p.second, second: p.first }.test({
    assert(swapped(Pair { first: 1, second: "one" }).first == "one");
})
```

## Sharing a type with other files

A struct, variant or function is private to its file unless declared `pub`. A `pub variant` exports every one of its cases, and a file that uses a case by its bare name imports it, like any other name. The alternative is to write it with its variant, `Shape.Circle`:

```
import { Shape, Circle } from "./shapes.aipl";
```
