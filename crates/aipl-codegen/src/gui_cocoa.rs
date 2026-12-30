// NOTE: plain `//` comments, not `//!` module docs, and no inner attributes:
// this file is `include!`d by the AOT runtime, which can carry neither.
//
// The window behind `show_window`, `show_view`, `next_event` and `close_window`: AppKit, reached
// through the Objective-C runtime. Shared by the JIT and the AOT runtime, so the two draw the same window. Nothing is
// linked: AppKit is loaded with `dlopen` on the first call and every Objective-C entry point is
// found with `dlsym` (loading AppKit brings the Objective-C runtime in with it), so a program that
// never opens a window starts exactly as fast as one built without this, and the linker needs no
// framework flag. Only `core` and libc are used, which is all the AOT runtime has: nothing here
// allocates beyond one scratch buffer, so the view's text form is read as a stream.
//
// # The text form of a view
//
// What `show_view` is given: one element a line, a child indented two spaces under its parent.
//
//     column spacing=8 padding=16
//       label "Todo" size=24 bold
//       row spacing=8
//         checkbox "Buy milk" checked
//         label "(done)" muted strike
//       field placeholder="What needs doing?" width=220
//       separator
//       button "Clear done"
//
// A line is the element's name, then in any order: its text in double quotes (a label, button or
// checkbox has one), `name=number` and `name="text"` attributes, and flags. In a quoted text `\\`,
// `\"`, `\n` and `\t` stand for a backslash, a quote, a newline and a tab. The view is one `column`
// or `row` and what is under it.
//
//     column, row      children; `spacing=` between them, `padding=` around them (points); a
//                      column with the flag `scroll` is as tall as the space it is given and no
//                      taller, and has a scroll bar when its children are taller than that
//     label "text"     `size=` points; flags `bold`, `muted` (the secondary color), `strike`
//     button "text"    a push button; needs a key, and a click gives `clicked <key>`
//     checkbox "text"  flag `checked`
//     field            a text field: `value="text"`, `placeholder="text"`
//     separator        a thin line across its column
//
// Any element takes `width=` (points) and `key="name"`: a key is up to 64 letters, digits and
// `- _ . : /`, and names the element in the events it causes. A button has to have one, and a field
// with one tells the program what is typed into it (see Events); a field without is drawn and says
// nothing. Two fields may not have the same key. The root
// takes `icon="glyph"`, a glyph (or a short word) drawn white on a colored tile as the application's
// icon in the Dock and the Cmd-Tab switcher; without one the icon is the first letter of the
// program's name, on a tile colored from the name. A line the reader cannot make sense of stops the
// view, and the error says which line and why.
//
// # Events
//
// `show_view` shows the view and returns; `next_event` waits for something the program should hear
// and gives it as text:
//
//     clicked <key>    the button with that key was clicked
//     changed <key> "text"
//                      the field with that key was typed into: `text` is everything it holds now,
//                      written as in a view (`\\`, `\"`, `\n` and `\t`), so a burst of keystrokes
//                      the program has not yet heard is one event, the last text
//     submitted <key>  Return was pressed in the field with that key
//     close_requested  the window's close button or Cmd-W was used: the window is still open
//     quit_requested   Cmd-Q was used: the window is still open
//     closed           the window is gone (the program closed it, or there never was one)
//
// A scrolling column the program has shown again is scrolled as far as it was (the first with the
// first, and so on in the order they are written), as far as its new children reach.
//
// A field the program has shown again keeps its focus and its selection: the new window contents
// are built afresh (AppKit takes first responder from a field moved to a new container), and the
// field with the key that was being typed into is made first responder again with its selection
// put back, clamped to the text it now holds. What a field's undo history and an input method's
// unfinished composition held does not survive a new view.
//
// The runtime closes nothing of its own accord: a program that hears a request decides whether
// to `close_window` or to carry on, which is how it can ask about unsaved changes first. The main
// menu has Quit (Cmd-Q), Close Window (Cmd-W) and Edit (Cmd-Z, X, C, V and A, which a text field
// takes). AppKit has to be used from the process's main
// thread, so a program run anywhere else gets an error from `show_view`.

use core::ffi::{c_char, c_int, c_void};

extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn malloc(size: usize) -> *mut c_void;
    fn free(pointer: *mut c_void);
    // Whether the calling thread is the process's main thread, which AppKit needs.
    fn pthread_main_np() -> c_int;
}

const RTLD_NOW: c_int = 2;
// `RTLD_DEFAULT` on macOS: search every image already loaded.
const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;

// An Objective-C object, class or selector.
type Id = *mut c_void;
type Selector = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Size {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    origin: Point,
    size: Size,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EdgeInsets {
    top: f64,
    left: f64,
    bottom: f64,
    right: f64,
}

// ---------- The view's text form ----------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Column,
    Row,
    Label,
    Button,
    Checkbox,
    Field,
    Separator,
}

impl Kind {
    fn is_container(self) -> bool {
        matches!(self, Kind::Column | Kind::Row)
    }

    fn has_text(self) -> bool {
        matches!(self, Kind::Label | Kind::Button | Kind::Checkbox)
    }
}

// One line of a view, read: its depth, what it is, and what it says. A text is kept as written,
// escapes and all, and `unescape` reads it where it is used.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Item<'a> {
    depth: usize,
    kind: Kind,
    text: Option<&'a [u8]>,
    value: Option<&'a [u8]>,
    placeholder: Option<&'a [u8]>,
    key: Option<&'a [u8]>,
    icon: Option<&'a [u8]>,
    spacing: f64,
    padding: f64,
    size: f64,
    width: f64,
    bold: bool,
    muted: bool,
    strike: bool,
    checked: bool,
    scroll: bool,
}

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte == b'_'
}

// The quoted text that starts at `at` (a `"`): what is between the quotes as written, and where
// the line goes on.
fn read_string(line: &[u8], at: usize) -> Result<(&[u8], usize), &'static str> {
    let mut end = at + 1;
    while end < line.len() {
        match line[end] {
            b'\\' => end += 2,
            b'"' => return Ok((&line[at + 1..end], end + 1)),
            _ => end += 1,
        }
    }
    Err("a quoted text is not closed")
}

// The whole number that starts at `at`, and where the line goes on.
fn read_number(line: &[u8], at: usize) -> Result<(f64, usize), &'static str> {
    let mut end = at;
    let mut number = 0.0;
    while end < line.len() && line[end].is_ascii_digit() {
        number = number * 10.0 + f64::from(line[end] - b'0');
        end += 1;
    }
    if end == at || end - at > 6 {
        return Err("expected a whole number of up to six digits");
    }
    Ok((number, end))
}

// A line of a view: `None` for a blank one.
fn parse_line(line: &[u8]) -> Result<Option<Item<'_>>, &'static str> {
    let mut at = 0;
    while at < line.len() && line[at] == b' ' {
        at += 1;
    }
    if at == line.len() {
        return Ok(None);
    }
    if at % 2 != 0 {
        return Err("indent each level by two spaces");
    }
    let depth = at / 2;
    let start = at;
    while at < line.len() && is_name_byte(line[at]) {
        at += 1;
    }
    let kind =
        match &line[start..at] {
            b"column" => Kind::Column,
            b"row" => Kind::Row,
            b"label" => Kind::Label,
            b"button" => Kind::Button,
            b"checkbox" => Kind::Checkbox,
            b"field" => Kind::Field,
            b"separator" => Kind::Separator,
            _ => return Err(
                "not an element: expected column, row, label, button, checkbox, field or separator",
            ),
        };
    let mut item = Item {
        depth,
        kind,
        text: None,
        value: None,
        placeholder: None,
        key: None,
        icon: None,
        spacing: 8.0,
        padding: 0.0,
        size: 0.0,
        width: 0.0,
        bold: false,
        muted: false,
        strike: false,
        checked: false,
        scroll: false,
    };
    loop {
        let gap = at;
        while at < line.len() && line[at] == b' ' {
            at += 1;
        }
        if at == line.len() {
            break;
        }
        if at == gap {
            return Err("expected a space");
        }
        if line[at] == b'"' {
            let (text, next) = read_string(line, at)?;
            if !kind.has_text() || item.text.is_some() {
                return Err("this element takes no text in quotes, or only one");
            }
            item.text = Some(text);
            at = next;
            continue;
        }
        let start = at;
        while at < line.len() && is_name_byte(line[at]) {
            at += 1;
        }
        if at == start {
            return Err("unexpected character");
        }
        let name = &line[start..at];
        if at < line.len() && line[at] == b'=' {
            at += 1;
            if at < line.len() && line[at] == b'"' {
                let (text, next) = read_string(line, at)?;
                at = next;
                match name {
                    b"key" => {
                        if !is_valid_key(text) {
                            return Err("a key is up to 64 letters, digits and - _ . : /");
                        }
                        item.key = Some(text);
                    }
                    b"icon" if kind.is_container() && depth == 0 => {
                        if text.is_empty() || text.len() > MAX_ICON {
                            return Err("an icon is a glyph, or a short word, in up to 16 bytes");
                        }
                        item.icon = Some(text);
                    }
                    b"value" if kind == Kind::Field => item.value = Some(text),
                    b"placeholder" if kind == Kind::Field => item.placeholder = Some(text),
                    _ => return Err("this element has no attribute of that name with a text"),
                }
            } else {
                let (number, next) = read_number(line, at)?;
                at = next;
                match name {
                    b"spacing" if kind.is_container() => item.spacing = number,
                    b"padding" if kind.is_container() => item.padding = number,
                    b"size" if kind == Kind::Label => item.size = number,
                    b"width" => item.width = number,
                    _ => return Err("this element has no attribute of that name with a number"),
                }
            }
        } else {
            match name {
                b"bold" if kind == Kind::Label => item.bold = true,
                b"muted" if kind == Kind::Label => item.muted = true,
                b"strike" if kind == Kind::Label => item.strike = true,
                b"checked" if kind == Kind::Checkbox => item.checked = true,
                b"scroll" if kind == Kind::Column => item.scroll = true,
                _ => return Err("this element has no flag of that name"),
            }
        }
    }
    if kind.has_text() && item.text.is_none() {
        return Err("this element needs its text in quotes");
    }
    if kind == Kind::Button && item.key.is_none() {
        return Err("a button needs a key to name its clicks");
    }
    Ok(Some(item))
}

// Each line of `view` in turn, with the number of the line an error is in.
fn parse_view<'a>(
    view: &'a [u8],
    each: &mut dyn FnMut(Item<'a>) -> Result<(), &'static str>,
) -> Result<(), (usize, &'static str)> {
    for (index, line) in view.split(|byte| *byte == b'\n').enumerate() {
        match parse_line(line) {
            Ok(Some(item)) => each(item).map_err(|why| (index + 1, why))?,
            Ok(None) => {}
            Err(why) => return Err((index + 1, why)),
        }
    }
    Ok(())
}

// A quoted text with its escapes read, into `out` (which has room: the text is never longer written
// than read), and how long it came to.
fn unescape(raw: &[u8], out: &mut [u8]) -> Result<usize, &'static str> {
    let mut length = 0;
    let mut at = 0;
    while at < raw.len() {
        if raw[at] == b'\\' {
            out[length] = match raw.get(at + 1) {
                Some(b'\\') => b'\\',
                Some(b'"') => b'"',
                Some(b'n') => b'\n',
                Some(b't') => b'\t',
                _ => return Err("a backslash in a text stands for \\\\, \\\", \\n or \\t"),
            };
            at += 2;
        } else {
            out[length] = raw[at];
            at += 1;
        }
        length += 1;
    }
    Ok(length)
}

// ---------- Objective-C ----------

// The Objective-C runtime entry points the windows need.
struct Objc {
    get_class: unsafe extern "C" fn(*const c_char) -> Id,
    register_selector: unsafe extern "C" fn(*const c_char) -> Selector,
    /// `objc_msgSend`. Its real signature is whatever the selector's method has, so each call
    /// casts it to that: see `send!`.
    send: *const c_void,
    pool_push: unsafe extern "C" fn() -> *mut c_void,
    pool_pop: unsafe extern "C" fn(*mut c_void),
    /// `objc_allocateClassPair`, `class_addMethod` and `objc_registerClassPair`, which make the
    /// class whose methods hear the window's requests.
    allocate_class: unsafe extern "C" fn(Id, *const c_char, usize) -> Id,
    add_method: unsafe extern "C" fn(Id, Selector, *const c_void, *const c_char) -> i8,
    register_class: unsafe extern "C" fn(Id),
}

// Send `$selector` to `$receiver`: `[receiver selector:args]`. `[$arg_type, ..] -> $ret` is
// the method's signature, which the caller must get right: nothing checks it.
macro_rules! send {
    ($objc:expr, $receiver:expr, $selector:literal, [$($arg_type:ty),*] -> $ret:ty $(, $arg:expr)*) => {{
        let objc: &Objc = &$objc;
        let selector = (objc.register_selector)(concat!($selector, "\0").as_ptr() as *const c_char);
        let function: unsafe extern "C" fn(Id, Selector $(, $arg_type)*) -> $ret =
            core::mem::transmute(objc.send);
        function($receiver, selector $(, $arg)*)
    }};
}

unsafe fn symbol(name: &'static [u8]) -> *mut c_void {
    dlsym(RTLD_DEFAULT, name.as_ptr() as *const c_char)
}

unsafe fn load() -> Option<Objc> {
    let appkit = dlopen(
        b"/System/Library/Frameworks/AppKit.framework/AppKit\0".as_ptr() as *const c_char,
        RTLD_NOW,
    );
    if appkit.is_null() {
        return None;
    }
    let get_class = symbol(b"objc_getClass\0");
    let register_selector = symbol(b"sel_registerName\0");
    let send = symbol(b"objc_msgSend\0");
    let pool_push = symbol(b"objc_autoreleasePoolPush\0");
    let pool_pop = symbol(b"objc_autoreleasePoolPop\0");
    let allocate_class = symbol(b"objc_allocateClassPair\0");
    let add_method = symbol(b"class_addMethod\0");
    let register_class = symbol(b"objc_registerClassPair\0");
    if get_class.is_null()
        || allocate_class.is_null()
        || add_method.is_null()
        || register_class.is_null()
        || register_selector.is_null()
        || send.is_null()
        || pool_push.is_null()
        || pool_pop.is_null()
    {
        return None;
    }
    Some(Objc {
        get_class: core::mem::transmute(get_class),
        register_selector: core::mem::transmute(register_selector),
        send,
        pool_push: core::mem::transmute(pool_push),
        pool_pop: core::mem::transmute(pool_pop),
        allocate_class: core::mem::transmute(allocate_class),
        add_method: core::mem::transmute(add_method),
        register_class: core::mem::transmute(register_class),
    })
}

unsafe fn class(objc: &Objc, name: &'static [u8]) -> Id {
    (objc.get_class)(name.as_ptr() as *const c_char)
}

// An `NSString` holding `bytes` (UTF-8), released with the enclosing autorelease pool.
unsafe fn string(objc: &Objc, bytes: &[u8]) -> Id {
    const UTF8_ENCODING: u64 = 4;
    let allocated = send!(*objc, class(objc, b"NSString\0"), "alloc", [] -> Id);
    let initialized = send!(
        *objc, allocated, "initWithBytes:length:encoding:", [*const u8, u64, u64] -> Id,
        bytes.as_ptr(), bytes.len() as u64, UTF8_ENCODING
    );
    send!(*objc, initialized, "autorelease", [] -> Id)
}

// The value of a global `NSString` constant AppKit exports, such as `NSFontAttributeName`.
unsafe fn constant(name: &'static [u8]) -> Option<Id> {
    let at = symbol(name) as *const Id;
    if at.is_null() {
        None
    } else {
        Some(*at)
    }
}

// ---------- Building a view ----------

// The most containers one inside another.
const MAX_DEPTH: usize = 32;

// How big a window opens, and how small it can be made, in points. A window opens this big, or as
// big as its contents need if that is more, but never more than the opening limit (a person can
// make it bigger, and a label that does not fit is cut short); it can be shrunk until the minimum,
// and no further, whatever its contents: labels give way to the window, as far as truncating, so
// that a long line of text cannot hold a window wide. The minimum is small enough that few would
// want smaller, and not so small that a window is a title bar.
const DEFAULT_WIDTH: f64 = 480.0;
const DEFAULT_HEIGHT: f64 = 360.0;
const LIMIT_WIDTH: f64 = 960.0;
const LIMIT_HEIGHT: f64 = 720.0;
const MINIMUM_WIDTH: f64 = 240.0;
const MINIMUM_HEIGHT: f64 = 160.0;
// The least height a scrolling column is given, so that a window made small leaves a list a
// few lines, not nothing.
const SCROLL_LEAST: f64 = 64.0;
// How many scrolling columns of one view have their scroll position kept when it is shown again.
const MAX_SCROLLS: usize = 8;

// The layout priority of what gives way to a window: below the 500 at which a window holds its size.
const WINDOW_FOLLOWS: f32 = 250.0;

// `wanted` points, if that is within `least` and `most`, else the nearer of them.
fn clamped(wanted: f64, least: f64, most: f64) -> f64 {
    if wanted < least {
        least
    } else if wanted > most {
        most
    } else {
        wanted
    }
}

// Makes the views a view's lines describe, a line at a time.
struct Builder<'o> {
    objc: &'o Objc,
    /// What a button's clicks are sent to: the delegate, and its method for them.
    delegate: Id,
    clicked: Selector,
    /// Room for a text with its escapes read.
    scratch: *mut u8,
    scratch_length: usize,
    /// The containers a line may go under: the one at each depth above the line last added.
    open: [Id; MAX_DEPTH],
    /// How much padding each of them has, which a separator is kept inside.
    padding: [f64; MAX_DEPTH],
    count: usize,
    root: Id,
    /// The glyph the root asks to have as the application's icon, or `null`.
    icon: Id,
}

impl Builder<'_> {
    unsafe fn text(&self, written: &[u8]) -> Result<Id, &'static str> {
        let room = core::slice::from_raw_parts_mut(self.scratch, self.scratch_length);
        let length = unescape(written, room)?;
        Ok(string(self.objc, &room[..length]))
    }

    unsafe fn label(&self, item: &Item<'_>) -> Result<Id, &'static str> {
        let objc = self.objc;
        let text = self.text(item.text.unwrap_or(b""))?;
        let size = if item.size > 0.0 {
            item.size
        } else {
            send!(*objc, class(objc, b"NSFont\0"), "systemFontSize", [] -> f64)
        };
        let font = if item.bold {
            send!(*objc, class(objc, b"NSFont\0"), "boldSystemFontOfSize:", [f64] -> Id, size)
        } else {
            send!(*objc, class(objc, b"NSFont\0"), "systemFontOfSize:", [f64] -> Id, size)
        };
        let color = if item.muted {
            send!(*objc, class(objc, b"NSColor\0"), "secondaryLabelColor", [] -> Id)
        } else {
            send!(*objc, class(objc, b"NSColor\0"), "labelColor", [] -> Id)
        };
        // The look is the string's own attributes, so a struck-through label and a plain one are
        // made the same way.
        let attributes =
            send!(*objc, class(objc, b"NSMutableDictionary\0"), "dictionary", [] -> Id);
        if let Some(name) = constant(b"NSFontAttributeName\0") {
            send!(*objc, attributes, "setObject:forKey:", [Id, Id] -> (), font, name);
        }
        if let Some(name) = constant(b"NSForegroundColorAttributeName\0") {
            send!(*objc, attributes, "setObject:forKey:", [Id, Id] -> (), color, name);
        }
        if item.strike {
            if let Some(name) = constant(b"NSStrikethroughStyleAttributeName\0") {
                let single =
                    send!(*objc, class(objc, b"NSNumber\0"), "numberWithInt:", [i32] -> Id, 1);
                send!(*objc, attributes, "setObject:forKey:", [Id, Id] -> (), single, name);
            }
        }
        let styled = send!(*objc, class(objc, b"NSAttributedString\0"), "alloc", [] -> Id);
        let styled = send!(
            *objc, styled, "initWithString:attributes:", [Id, Id] -> Id, text, attributes
        );
        let styled = send!(*objc, styled, "autorelease", [] -> Id);
        let empty = string(objc, b"");
        let label =
            send!(*objc, class(objc, b"NSTextField\0"), "labelWithString:", [Id] -> Id, empty);
        send!(*objc, label, "setAttributedStringValue:", [Id] -> (), styled);
        // A label that does not fit is cut short, with an ellipsis, and gives way to the window
        // when it is made narrow: below the priority at which a window holds its size.
        send!(*objc, label, "setLineBreakMode:", [i64] -> (), 4);
        send!(
            *objc, label, "setContentCompressionResistancePriority:forOrientation:", [f32, i64] -> (),
            WINDOW_FOLLOWS, 0
        );
        Ok(label)
    }

    // A scroll view that shows `stack` as tall as the space it is given: the stack is as wide as
    // the scroll view and as tall as its children want, and the scroll view has a bar when that is
    // more than it has. It has no wish about its height, which is why the column around it asks
    // for its views to fill it (`add`), and never less than `SCROLL_LEAST` of it.
    unsafe fn scrolling(&self, stack: Id) -> Id {
        let objc = self.objc;
        let scroll = send!(*objc, class(objc, b"NSScrollView\0"), "alloc", [] -> Id);
        let scroll = send!(*objc, scroll, "init", [] -> Id);
        let scroll = send!(*objc, scroll, "autorelease", [] -> Id);
        send!(*objc, scroll, "setHasVerticalScroller:", [i8] -> (), 1);
        send!(*objc, scroll, "setHasHorizontalScroller:", [i8] -> (), 0);
        send!(*objc, scroll, "setAutohidesScrollers:", [i8] -> (), 1);
        // The window's own background shows through, and there is no frame around the list.
        send!(*objc, scroll, "setDrawsBackground:", [i8] -> (), 0);
        send!(*objc, scroll, "setBorderType:", [u64] -> (), 0);
        send!(*objc, scroll, "setTranslatesAutoresizingMaskIntoConstraints:", [i8] -> (), 0);
        send!(*objc, stack, "setTranslatesAutoresizingMaskIntoConstraints:", [i8] -> (), 0);
        send!(*objc, scroll, "setDocumentView:", [Id] -> (), stack);
        let clip = send!(*objc, scroll, "contentView", [] -> Id);
        for anchor in [
            b"leadingAnchor\0".as_slice(),
            b"topAnchor\0",
            b"widthAnchor\0",
        ] {
            let selector = selector(objc, anchor);
            let own: unsafe extern "C" fn(Id, Selector) -> Id = core::mem::transmute(objc.send);
            let same = send!(
                *objc, own(stack, selector), "constraintEqualToAnchor:", [Id] -> Id,
                own(clip, selector)
            );
            send!(*objc, same, "setActive:", [i8] -> (), 1);
        }
        // The list gives up height before anything else in its column does.
        send!(
            *objc, scroll, "setContentHuggingPriority:forOrientation:", [f32, i64] -> (), 1.0, 1
        );
        let least = send!(
            *objc, send!(*objc, scroll, "heightAnchor", [] -> Id),
            "constraintGreaterThanOrEqualToConstant:", [f64] -> Id, SCROLL_LEAST
        );
        send!(*objc, least, "setActive:", [i8] -> (), 1);
        scroll
    }

    unsafe fn make(&self, item: &Item<'_>) -> Result<Id, &'static str> {
        let objc = self.objc;
        Ok(match item.kind {
            Kind::Column | Kind::Row => {
                let stack = send!(*objc, class(objc, b"NSStackView\0"), "alloc", [] -> Id);
                let stack = send!(*objc, stack, "init", [] -> Id);
                let stack = send!(*objc, stack, "autorelease", [] -> Id);
                let column = item.kind == Kind::Column;
                // Vertical or horizontal; children along the leading edge of a column, and
                // centered on a row's middle.
                send!(*objc, stack, "setOrientation:", [i64] -> (), i64::from(column));
                send!(*objc, stack, "setAlignment:", [i64] -> (), if column { 5 } else { 12 });
                send!(*objc, stack, "setSpacing:", [f64] -> (), item.spacing);
                let all = item.padding;
                let insets = EdgeInsets {
                    top: all,
                    left: all,
                    bottom: all,
                    right: all,
                };
                send!(*objc, stack, "setEdgeInsets:", [EdgeInsets] -> (), insets);
                stack
            }
            Kind::Label => self.label(item)?,
            Kind::Button => {
                let title = self.text(item.text.unwrap_or(b""))?;
                let button = send!(
                    *objc, class(objc, b"NSButton\0"), "buttonWithTitle:target:action:",
                    [Id, Id, Selector] -> Id, title, self.delegate, self.clicked
                );
                // The key is how the delegate tells which button was clicked.
                let key = self.text(item.key.unwrap_or(b""))?;
                send!(*objc, button, "setIdentifier:", [Id] -> (), key);
                button
            }
            Kind::Checkbox => {
                let title = self.text(item.text.unwrap_or(b""))?;
                let box_ = send!(
                    *objc, class(objc, b"NSButton\0"), "checkboxWithTitle:target:action:",
                    [Id, Id, Selector] -> Id, title, core::ptr::null_mut(), core::ptr::null_mut()
                );
                if item.checked {
                    send!(*objc, box_, "setState:", [i64] -> (), 1);
                }
                box_
            }
            Kind::Field => {
                let value = self.text(item.value.unwrap_or(b""))?;
                let field = send!(
                    *objc, class(objc, b"NSTextField\0"), "textFieldWithString:", [Id] -> Id, value
                );
                if let Some(placeholder) = item.placeholder {
                    let placeholder = self.text(placeholder)?;
                    send!(*objc, field, "setPlaceholderString:", [Id] -> (), placeholder);
                }
                if let Some(key) = item.key {
                    // The key is how the delegate tells which field was typed into; a field
                    // without one tells it nothing.
                    let key = self.text(key)?;
                    send!(*objc, field, "setIdentifier:", [Id] -> (), key);
                    send!(*objc, field, "setDelegate:", [Id] -> (), self.delegate);
                }
                field
            }
            Kind::Separator => {
                let line = send!(*objc, class(objc, b"NSBox\0"), "alloc", [] -> Id);
                let line = send!(*objc, line, "init", [] -> Id);
                let line = send!(*objc, line, "autorelease", [] -> Id);
                // `NSBoxSeparator`.
                send!(*objc, line, "setBoxType:", [u64] -> (), 2);
                // Its width follows its container's, which follows the window's, so it has no
                // wish of its own about its width: any it had, even a weak one, is held against
                // the window and pins the window's width to what the contents would take.
                for resistance in [false, true] {
                    if resistance {
                        send!(
                            *objc, line, "setContentCompressionResistancePriority:forOrientation:",
                            [f32, i64] -> (), 1.0, 0
                        );
                    } else {
                        send!(
                            *objc, line, "setContentHuggingPriority:forOrientation:",
                            [f32, i64] -> (), 1.0, 0
                        );
                    }
                }
                line
            }
        })
    }

    // Add the view the line `item` describes, under the container it is indented beneath.
    unsafe fn add(&mut self, item: &Item<'_>) -> Result<(), &'static str> {
        let objc = self.objc;
        if item.depth >= MAX_DEPTH {
            return Err("nested too deeply");
        }
        if item.depth == 0 {
            if !self.root.is_null() {
                return Err("a view has one root: indent the other lines under it");
            }
            if !item.kind.is_container() {
                return Err("a view starts with a column or a row");
            }
        } else if item.depth > self.count {
            return Err("indented deeper than a container above it");
        }
        if item.kind == Kind::Field {
            if let Some(key) = item.key {
                // The events of a field are told apart by its key alone.
                let room = core::slice::from_raw_parts_mut(self.scratch, self.scratch_length);
                let length = unescape(key, room)?;
                if !self.root.is_null() && !find_field(objc, self.root, &room[..length]).is_null() {
                    return Err("two fields have the same key");
                }
            }
        }
        let container = self.make(item)?;
        // What goes under the parent, and is the window's contents if it has none: the column,
        // or the scroll view that shows it.
        let view = if item.scroll {
            self.scrolling(container)
        } else {
            container
        };
        if item.width > 0.0 || item.kind == Kind::Separator {
            send!(*objc, view, "setTranslatesAutoresizingMaskIntoConstraints:", [i8] -> (), 0);
        }
        if item.width > 0.0 {
            let anchor = send!(*objc, view, "widthAnchor", [] -> Id);
            let fixed = send!(
                *objc, anchor, "constraintEqualToConstant:", [f64] -> Id, item.width
            );
            send!(*objc, fixed, "setActive:", [i8] -> (), 1);
        }
        if item.depth == 0 {
            self.root = view;
            if let Some(glyph) = item.icon {
                self.icon = self.text(glyph)?;
            }
        } else {
            let parent = self.open[item.depth - 1];
            send!(*objc, parent, "addArrangedSubview:", [Id] -> (), view);
            if item.scroll {
                // The views of a column that holds a list share its height out by how much each
                // wants to keep its own (`Fill`), which the list wants least, so it takes what
                // the others leave.
                send!(*objc, parent, "setDistribution:", [i64] -> (), 0);
            }
            if item.kind == Kind::Separator || item.scroll {
                // As wide as the container's inside; a separator is a point thick.
                let across = send!(*objc, send!(*objc, view, "widthAnchor", [] -> Id),
                    "constraintEqualToAnchor:constant:", [Id, f64] -> Id,
                    send!(*objc, parent, "widthAnchor", [] -> Id),
                    -2.0 * self.padding[item.depth - 1]);
                send!(*objc, across, "setActive:", [i8] -> (), 1);
            }
            if item.kind == Kind::Separator {
                let thin = send!(
                    *objc, send!(*objc, view, "heightAnchor", [] -> Id),
                    "constraintEqualToConstant:", [f64] -> Id, 1.0
                );
                send!(*objc, thin, "setActive:", [i8] -> (), 1);
            }
        }
        if item.kind.is_container() {
            // The children go in the column itself, not in the scroll view that may show it.
            self.open[item.depth] = container;
            self.padding[item.depth] = item.padding;
            self.count = item.depth + 1;
        } else {
            self.count = item.depth;
        }
        Ok(())
    }
}

// The text field under `view` (or `view`) whose key is `key`, or null: the keyed fields are found by
// looking, since the window holds them and the runtime keeps no list of its own.
unsafe fn find_field(objc: &Objc, view: Id, key: &[u8]) -> Id {
    if view.is_null() {
        return view;
    }
    let field = class(objc, b"NSTextField\0");
    if send!(*objc, view, "isKindOfClass:", [Id] -> i8, field) != 0 {
        if let Some((found, length)) = key_of(view) {
            if &found[..length] == key {
                return view;
            }
        }
    }
    let children = send!(*objc, view, "subviews", [] -> Id);
    let count = send!(*objc, children, "count", [] -> u64);
    for index in 0..count {
        let child = send!(*objc, children, "objectAtIndex:", [u64] -> Id, index);
        let found = find_field(objc, child, key);
        if !found.is_null() {
            return found;
        }
    }
    core::ptr::null_mut()
}

// How far each scrolling column under a view is scrolled, in the order they come in the tree.
struct Scrolls {
    offsets: [f64; MAX_SCROLLS],
    count: usize,
}

unsafe fn is_scroll_view(objc: &Objc, view: Id) -> bool {
    send!(*objc, view, "isKindOfClass:", [Id] -> i8, class(objc, b"NSScrollView\0")) != 0
}

// Note how far each scroll view at or under `view` is scrolled, from its top.
unsafe fn note_scrolls(objc: &Objc, view: Id, seen: &mut Scrolls) {
    if view.is_null() {
        return;
    }
    if is_scroll_view(objc, view) && seen.count < MAX_SCROLLS {
        let clip = send!(*objc, view, "contentView", [] -> Id);
        seen.offsets[seen.count] = send!(*objc, clip, "bounds", [] -> Rect).origin.y;
        seen.count += 1;
    }
    let children = send!(*objc, view, "subviews", [] -> Id);
    let count = send!(*objc, children, "count", [] -> u64);
    for index in 0..count {
        note_scrolls(
            objc,
            send!(*objc, children, "objectAtIndex:", [u64] -> Id, index),
            seen,
        );
    }
}

// Scroll the scroll views at or under `view`, in the order `note_scrolls` found theirs, as far as
// they were, or as far as their contents now reach. `next` is how many have been given theirs.
unsafe fn restore_scrolls(objc: &Objc, view: Id, seen: &Scrolls, next: &mut usize) {
    if view.is_null() {
        return;
    }
    if is_scroll_view(objc, view) && *next < seen.count {
        let wanted = seen.offsets[*next];
        *next += 1;
        let clip = send!(*objc, view, "contentView", [] -> Id);
        let document = send!(*objc, view, "documentView", [] -> Id);
        let held = send!(*objc, document, "frame", [] -> Rect).size.height;
        let shown = send!(*objc, clip, "bounds", [] -> Rect).size.height;
        let top = wanted.min((held - shown).max(0.0));
        send!(*objc, clip, "scrollToPoint:", [Point] -> (), Point { x: 0.0, y: top });
        send!(*objc, view, "reflectScrolledClipView:", [Id] -> (), clip);
    }
    let children = send!(*objc, view, "subviews", [] -> Id);
    let count = send!(*objc, children, "count", [] -> u64);
    for index in 0..count {
        let child = send!(*objc, children, "objectAtIndex:", [u64] -> Id, index);
        restore_scrolls(objc, child, seen, next);
    }
}

// A range of characters in a text, as `NSRange`.
#[repr(C)]
#[derive(Clone, Copy)]
struct TextRange {
    location: u64,
    length: u64,
}

// The field being typed into: its key, and what is selected in it. `None` when the window's first
// responder is not a keyed field's editor.
struct Focus {
    key: [u8; MAX_KEY],
    key_length: usize,
    selection: TextRange,
}

unsafe fn focus_of(objc: &Objc, window: Id) -> Option<Focus> {
    if window.is_null() {
        return None;
    }
    let editor = send!(*objc, window, "firstResponder", [] -> Id);
    if editor.is_null()
        || send!(*objc, editor, "isKindOfClass:", [Id] -> i8, class(objc, b"NSTextView\0")) == 0
    {
        return None;
    }
    // The editor of a field has the field as its delegate.
    let field = send!(*objc, editor, "delegate", [] -> Id);
    if field.is_null()
        || send!(*objc, field, "isKindOfClass:", [Id] -> i8, class(objc, b"NSTextField\0")) == 0
    {
        return None;
    }
    let (key, key_length) = key_of(field)?;
    Some(Focus {
        key,
        key_length,
        selection: send!(*objc, editor, "selectedRange", [] -> TextRange),
    })
}

// Make the field `focus` was in, which `root` holds a new one of, the field being typed into again,
// with what was selected selected, as far as what it holds now reaches.
unsafe fn restore_focus(objc: &Objc, window: Id, root: Id, focus: &Focus) {
    let field = find_field(objc, root, &focus.key[..focus.key_length]);
    if field.is_null() {
        return;
    }
    send!(*objc, window, "makeFirstResponder:", [Id] -> i8, field);
    let editor = send!(*objc, field, "currentEditor", [] -> Id);
    if editor.is_null() {
        return;
    }
    let held = send!(*objc, send!(*objc, field, "stringValue", [] -> Id), "length", [] -> u64);
    let location = focus.selection.location.min(held);
    let length = focus.selection.length.min(held - location);
    send!(*objc, editor, "setSelectedRange:", [TextRange] -> (), TextRange { location, length });
}

// ---------- Events ----------

// What a window tells the program: see the top of this file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    CloseRequested,
    QuitRequested,
    Closed,
    // A button was clicked: the `Pending` says which, by its key.
    Clicked,
    // A field was typed into: the `Pending` says which, by its key. What it holds is read when the
    // event is handed over, not when it happened.
    Changed,
    // Return was pressed in a field: the `Pending` says which, by its key.
    Submitted,
}

// The most bytes in a key.
const MAX_KEY: usize = 64;

// The most bytes in the text of an icon.
const MAX_ICON: usize = 16;

// Whether `key` is one: up to `MAX_KEY` letters, digits and `-`, `_`, `.`, `:` and `/`. What a key
// may hold is kept small so that an event can be told as plain words.
fn is_valid_key(key: &[u8]) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY
        && key
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:/".contains(byte))
}

// An event, with the key of the element that caused it when there is one.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pending {
    event: Event,
    key: [u8; MAX_KEY],
    key_length: usize,
}

impl Pending {
    const fn of(event: Event) -> Pending {
        Pending {
            event,
            key: [0; MAX_KEY],
            key_length: 0,
        }
    }

    // `event`, caused by the element with `key`.
    fn keyed(event: Event, key: &[u8]) -> Pending {
        let mut pending = Pending::of(event);
        let length = key.len().min(MAX_KEY);
        pending.key[..length].copy_from_slice(&key[..length]);
        pending.key_length = length;
        pending
    }

    fn clicked(key: &[u8]) -> Pending {
        Pending::keyed(Event::Clicked, key)
    }
}

// The `changed <key> "text"` that goes with the `Changed` event last handed out: its text is as long
// as the field's, so it is kept apart from the short events, in a buffer of its own that the next
// one replaces.
static mut CHANGED: (*mut u8, usize) = (core::ptr::null_mut(), 0);

// Write the event for the field `key` holding `text` as the one `Heard::of` gives for `Changed`.
unsafe fn keep_changed(key: &[u8], text: &[u8]) {
    let changed = &mut *core::ptr::addr_of_mut!(CHANGED);
    if !changed.0.is_null() {
        free(changed.0 as *mut c_void);
    }
    let mut before = [0u8; 8 + MAX_KEY + 2];
    let words = b"changed ";
    before[..words.len()].copy_from_slice(words);
    let mut length = words.len();
    let key = &key[..key.len().min(MAX_KEY)];
    before[length..length + key.len()].copy_from_slice(key);
    length += key.len();
    before[length] = b' ';
    before[length + 1] = b'"';
    length += 2;
    // No room for it: the event is then an empty text, which no program takes for one.
    *changed =
        escaped_into_view(&before[..length], text, b"\"").unwrap_or((core::ptr::null_mut(), 0));
}

// An event as `next_event` hands it over: its text.
#[derive(Clone, Copy, Debug)]
pub struct Heard {
    bytes: [u8; 16 + MAX_KEY],
    length: usize,
    /// Set for a `changed` event, whose text is `CHANGED`'s.
    changed: bool,
}

impl Heard {
    fn of(pending: &Pending) -> Heard {
        let mut heard = Heard {
            bytes: [0; 16 + MAX_KEY],
            length: 0,
            changed: pending.event == Event::Changed,
        };
        let name: &[u8] = match pending.event {
            Event::CloseRequested => b"close_requested",
            Event::QuitRequested => b"quit_requested",
            Event::Closed => b"closed",
            Event::Clicked => b"clicked ",
            Event::Changed => b"",
            Event::Submitted => b"submitted ",
        };
        heard.bytes[..name.len()].copy_from_slice(name);
        heard.length = name.len();
        if matches!(pending.event, Event::Clicked | Event::Submitted) {
            let key = &pending.key[..pending.key_length];
            heard.bytes[heard.length..heard.length + key.len()].copy_from_slice(key);
            heard.length += key.len();
        }
        heard
    }

    // The words of the event: `closed`, or `clicked save`, or `changed name "Ada"`. Good until the
    // next event is handed out.
    pub fn text(&self) -> &[u8] {
        if self.changed {
            unsafe {
                let (buffer, length) = *core::ptr::addr_of!(CHANGED);
                if buffer.is_null() {
                    return b"";
                }
                return core::slice::from_raw_parts(buffer, length);
            }
        }
        &self.bytes[..self.length]
    }
}

// The events the window has told the runtime of and `next_event` has not yet given out, oldest
// first. A window that is shouted at faster than the program listens loses the later ones.
struct Queue {
    items: [Pending; 8],
    length: usize,
}

impl Queue {
    fn push(&mut self, pending: Pending) {
        // What a field holds is read when its event is handed over, so one waiting already says it.
        if pending.event == Event::Changed && self.items[..self.length].contains(&pending) {
            return;
        }
        if self.length < self.items.len() {
            self.items[self.length] = pending;
            self.length += 1;
        }
    }

    fn pop(&mut self) -> Option<Pending> {
        if self.length == 0 {
            return None;
        }
        let first = self.items[0];
        self.items.copy_within(1..self.length, 0);
        self.length -= 1;
        Some(first)
    }
}

// The one queue, filled by the delegate's methods while AppKit runs them on the main thread and
// emptied by `next_event` on the same.
static mut QUEUE: Queue = Queue {
    items: [Pending::of(Event::Closed); 8],
    length: 0,
};

unsafe fn queue() -> &'static mut Queue {
    &mut *core::ptr::addr_of_mut!(QUEUE)
}

// What the delegate's methods need to read a sender's key, kept apart from the window state they
// are called from the middle of.
#[derive(Clone, Copy)]
struct Reader {
    send: *const c_void,
    identifier: Selector,
    utf8: Selector,
    /// `object`, of the notification a field's text changing posts.
    object: Selector,
    /// `insertNewline:`: what Return in a field asks its editor to do.
    newline: Selector,
}

static mut READER: Reader = Reader {
    send: core::ptr::null(),
    identifier: core::ptr::null_mut(),
    utf8: core::ptr::null_mut(),
    object: core::ptr::null_mut(),
    newline: core::ptr::null_mut(),
};

// The window is asked to close (its close button, Cmd-W): it is not closed, the program is told.
extern "C" fn window_should_close(_this: Id, _selector: Selector, _window: Id) -> i8 {
    unsafe { queue().push(Pending::of(Event::CloseRequested)) };
    0
}

// Quit is chosen (Cmd-Q): the program is told.
extern "C" fn quit_requested(_this: Id, _selector: Selector, _sender: Id) {
    unsafe { queue().push(Pending::of(Event::QuitRequested)) };
}

// The key an element was made with, which is its identifier: up to `MAX_KEY` bytes, and how many.
unsafe fn key_of(element: Id) -> Option<([u8; MAX_KEY], usize)> {
    let reader = *core::ptr::addr_of!(READER);
    if reader.send.is_null() || element.is_null() {
        return None;
    }
    let object: unsafe extern "C" fn(Id, Selector) -> Id = core::mem::transmute(reader.send);
    let text: unsafe extern "C" fn(Id, Selector) -> *const c_char =
        core::mem::transmute(reader.send);
    let identifier = object(element, reader.identifier);
    if identifier.is_null() {
        return None;
    }
    let chars = text(identifier, reader.utf8) as *const u8;
    if chars.is_null() {
        return None;
    }
    let mut key = [0u8; MAX_KEY];
    let mut length = 0;
    while length < MAX_KEY && *chars.add(length) != 0 {
        key[length] = *chars.add(length);
        length += 1;
    }
    Some((key, length))
}

// A button is clicked: the program is told, with the key the button was made with.
extern "C" fn clicked(_this: Id, _selector: Selector, sender: Id) {
    unsafe {
        if let Some((key, length)) = key_of(sender) {
            queue().push(Pending::clicked(&key[..length]));
        }
    }
}

// A field's text changed, whether typed, pasted, cut or undone: the program is told which field.
extern "C" fn text_changed(_this: Id, _selector: Selector, notification: Id) {
    unsafe {
        let reader = *core::ptr::addr_of!(READER);
        if reader.send.is_null() {
            return;
        }
        let object: unsafe extern "C" fn(Id, Selector) -> Id = core::mem::transmute(reader.send);
        let field = object(notification, reader.object);
        if let Some((key, length)) = key_of(field) {
            queue().push(Pending::keyed(Event::Changed, &key[..length]));
        }
    }
}

// A field's editor is asked to do something that is not typing a character. Return is the program's
// to hear, and it is taken; anything else (Tab, the arrow keys, Escape) is the editor's.
extern "C" fn text_command(
    _this: Id,
    _selector: Selector,
    field: Id,
    _editor: Id,
    command: Selector,
) -> i8 {
    unsafe {
        if command != (*core::ptr::addr_of!(READER)).newline {
            return 0;
        }
        match key_of(field) {
            Some((key, length)) => {
                queue().push(Pending::keyed(Event::Submitted, &key[..length]));
                1
            }
            None => 0,
        }
    }
}

// ---------- The window ----------

// What showing a window came to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shown {
    Done,
    // AppKit is not there to open one.
    Unavailable,
    // AppKit has to be used from the main thread, and this is not it.
    NotMainThread,
    // The view's text was not one: the line, and what is wrong with it.
    Refused { line: usize, why: &'static str },
}

// The application's icon: `glyph` (an `NSString`; the first letter of the program's name when
// `None`), in white on a rounded tile whose color is taken from the program's name, so that
// programs differ without being told to.
unsafe fn set_icon(objc: &Objc, application: Id, glyph: Option<Id>) {
    const SIDE: f64 = 512.0;
    let pool = (objc.pool_push)();
    let name = send!(
        *objc, send!(*objc, class(objc, b"NSProcessInfo\0"), "processInfo", [] -> Id),
        "processName", [] -> Id
    );
    let glyph = match glyph {
        Some(glyph) => glyph,
        None => {
            let first = send!(*objc, name, "substringToIndex:", [u64] -> Id, 1);
            send!(*objc, first, "uppercaseString", [] -> Id)
        }
    };
    let hue = (send!(*objc, name, "hash", [] -> u64) % 360) as f64 / 360.0;

    let image = send!(*objc, class(objc, b"NSImage\0"), "alloc", [] -> Id);
    let image =
        send!(*objc, image, "initWithSize:", [Size] -> Id, Size { width: SIDE, height: SIDE });
    send!(*objc, image, "lockFocus", [] -> ());

    // The tile, inset the way application icons are.
    let tile = send!(
        *objc, class(objc, b"NSColor\0"), "colorWithCalibratedHue:saturation:brightness:alpha:",
        [f64, f64, f64, f64] -> Id, hue, 0.6, 0.78, 1.0
    );
    send!(*objc, tile, "setFill", [] -> ());
    let inset = 40.0;
    let shape = send!(
        *objc, class(objc, b"NSBezierPath\0"), "bezierPathWithRoundedRect:xRadius:yRadius:",
        [Rect, f64, f64] -> Id,
        Rect {
            origin: Point { x: inset, y: inset },
            size: Size { width: SIDE - 2.0 * inset, height: SIDE - 2.0 * inset },
        },
        96.0, 96.0
    );
    send!(*objc, shape, "fill", [] -> ());

    // The glyph, centered.
    let attributes = send!(*objc, class(objc, b"NSMutableDictionary\0"), "dictionary", [] -> Id);
    let font = send!(*objc, class(objc, b"NSFont\0"), "boldSystemFontOfSize:", [f64] -> Id, 260.0);
    if let Some(key) = constant(b"NSFontAttributeName\0") {
        send!(*objc, attributes, "setObject:forKey:", [Id, Id] -> (), font, key);
    }
    if let Some(key) = constant(b"NSForegroundColorAttributeName\0") {
        let white = send!(*objc, class(objc, b"NSColor\0"), "whiteColor", [] -> Id);
        send!(*objc, attributes, "setObject:forKey:", [Id, Id] -> (), white, key);
    }
    let size = send!(*objc, glyph, "sizeWithAttributes:", [Id] -> Size, attributes);
    send!(
        *objc, glyph, "drawAtPoint:withAttributes:", [Point, Id] -> (),
        Point { x: (SIDE - size.width) / 2.0, y: (SIDE - size.height) / 2.0 },
        attributes
    );

    send!(*objc, image, "unlockFocus", [] -> ());
    send!(*objc, application, "setApplicationIconImage:", [Id] -> (), image);
    // The application keeps its own reference.
    send!(*objc, image, "release", [] -> ());
    (objc.pool_pop)(pool);
}

// AppKit, the one window, and the object that hears what it is told.
struct Gui {
    objc: Objc,
    application: Id,
    delegate: Id,
    /// The delegate's method for a button's clicks.
    clicked: Selector,
    /// `null` before the first view and after the window has been closed.
    window: Id,
    /// `NSDefaultRunLoopMode`.
    mode: Id,
}

static mut GUI: Option<Gui> = None;

unsafe fn selector(objc: &Objc, name: &'static [u8]) -> Selector {
    (objc.register_selector)(name.as_ptr() as *const c_char)
}

// The object whose methods hear the window's requests, of a class made for it.
unsafe fn make_delegate(objc: &Objc) -> Option<Id> {
    let class = (objc.allocate_class)(
        class(objc, b"NSObject\0"),
        b"AiplGuiDelegate\0".as_ptr() as *const c_char,
        0,
    );
    if class.is_null() {
        return None;
    }
    (objc.add_method)(
        class,
        selector(objc, b"windowShouldClose:\0"),
        window_should_close as *const c_void,
        b"c@:@\0".as_ptr() as *const c_char,
    );
    (objc.add_method)(
        class,
        selector(objc, b"aiplQuit:\0"),
        quit_requested as *const c_void,
        b"v@:@\0".as_ptr() as *const c_char,
    );
    (objc.add_method)(
        class,
        selector(objc, b"aiplClicked:\0"),
        clicked as *const c_void,
        b"v@:@\0".as_ptr() as *const c_char,
    );
    (objc.add_method)(
        class,
        selector(objc, b"controlTextDidChange:\0"),
        text_changed as *const c_void,
        b"v@:@\0".as_ptr() as *const c_char,
    );
    (objc.add_method)(
        class,
        selector(objc, b"control:textView:doCommandBySelector:\0"),
        text_command as *const c_void,
        b"c@:@@:\0".as_ptr() as *const c_char,
    );
    (objc.register_class)(class);
    let delegate = send!(*objc, class, "alloc", [] -> Id);
    Some(send!(*objc, delegate, "init", [] -> Id))
}

// The Edit menu's items: the title, the action sent down the responder chain (a selector's name,
// ending in a null), and the key that is Cmd and it (a capital also takes Shift).
const EDIT_MENU: [(&[u8], &[u8], &[u8]); 5] = [
    (b"Undo", b"undo:\0", b"z"),
    (b"Cut", b"cut:\0", b"x"),
    (b"Copy", b"copy:\0", b"c"),
    (b"Paste", b"paste:\0", b"v"),
    (b"Select All", b"selectAll:\0", b"a"),
];

// The main menu: Quit (Cmd-Q), which tells the program, and Close Window (Cmd-W), which asks the
// key window to close and so reaches the delegate the same way the close button does.
unsafe fn install_menu(objc: &Objc, application: Id, delegate: Id) {
    let menu = |title: Id| {
        let menu = send!(*objc, class(objc, b"NSMenu\0"), "alloc", [] -> Id);
        send!(*objc, menu, "initWithTitle:", [Id] -> Id, title)
    };
    let item_in = |bar: Id, submenu: Id| {
        let item = send!(*objc, class(objc, b"NSMenuItem\0"), "alloc", [] -> Id);
        let item = send!(*objc, item, "init", [] -> Id);
        send!(*objc, item, "setSubmenu:", [Id] -> (), submenu);
        send!(*objc, bar, "addItem:", [Id] -> (), item);
    };
    let bar = menu(string(objc, b""));

    let name = send!(
        *objc, send!(*objc, class(objc, b"NSProcessInfo\0"), "processInfo", [] -> Id),
        "processName", [] -> Id
    );
    let quit_title = send!(
        *objc, string(objc, b"Quit "), "stringByAppendingString:", [Id] -> Id, name
    );
    let app_menu = menu(name);
    let quit = send!(
        *objc, app_menu, "addItemWithTitle:action:keyEquivalent:", [Id, Selector, Id] -> Id,
        quit_title, selector(objc, b"aiplQuit:\0"), string(objc, b"q")
    );
    send!(*objc, quit, "setTarget:", [Id] -> (), delegate);
    item_in(bar, app_menu);

    let file_menu = menu(string(objc, b"File"));
    send!(
        *objc, file_menu, "addItemWithTitle:action:keyEquivalent:", [Id, Selector, Id] -> Id,
        string(objc, b"Close Window"), selector(objc, b"performClose:\0"), string(objc, b"w")
    );
    item_in(bar, file_menu);

    // Edit: what a text field takes its shortcuts from, which are the menu's key equivalents. The
    // actions have no target, so they go to whatever has the keyboard: the field being typed into.
    let edit_menu = menu(string(objc, b"Edit"));
    for (title, action, key) in EDIT_MENU {
        send!(
            *objc, edit_menu, "addItemWithTitle:action:keyEquivalent:", [Id, Selector, Id] -> Id,
            string(objc, title), selector(objc, action), string(objc, key)
        );
    }
    item_in(bar, edit_menu);

    send!(*objc, application, "setMainMenu:", [Id] -> (), bar);
}

unsafe fn start() -> Option<Gui> {
    let objc = load()?;
    let application = send!(objc, class(&objc, b"NSApplication\0"), "sharedApplication", [] -> Id);
    if application.is_null() {
        return None;
    }
    // A regular application, with a Dock icon and a menu bar.
    send!(objc, application, "setActivationPolicy:", [i64] -> i8, 0);
    let delegate = make_delegate(&objc)?;
    install_menu(&objc, application, delegate);
    set_icon(&objc, application, None);
    let mode = constant(b"NSDefaultRunLoopMode\0")?;
    *core::ptr::addr_of_mut!(READER) = Reader {
        send: objc.send,
        identifier: selector(&objc, b"identifier\0"),
        utf8: selector(&objc, b"UTF8String\0"),
        object: selector(&objc, b"object\0"),
        newline: selector(&objc, b"insertNewline:\0"),
    };
    let clicked = selector(&objc, b"aiplClicked:\0");
    Some(Gui {
        objc,
        application,
        delegate,
        clicked,
        window: core::ptr::null_mut(),
        mode,
    })
}

// The window state, started on first use. `None` when AppKit is not there.
unsafe fn gui() -> Option<&'static mut Gui> {
    let slot = &mut *core::ptr::addr_of_mut!(GUI);
    if slot.is_none() {
        *slot = start();
    }
    slot.as_mut()
}

impl Gui {
    // Show the view `view` in the window titled `title`, opening the window if there is none. A new
    // window opens at least `DEFAULT_WIDTH` by `DEFAULT_HEIGHT` and cannot be made smaller than
    // `MINIMUM_WIDTH` by `MINIMUM_HEIGHT`, when `sized` is set; otherwise it opens as big as its
    // contents need.
    unsafe fn show(&mut self, title: &[u8], view: &[u8], sized: bool) -> Shown {
        let objc = &self.objc;
        // What the program was typing into, to be typed into again in the view that replaces this.
        let focus = focus_of(objc, self.window);
        // And how far the lists were scrolled, to be scrolled as far again.
        let mut scrolled = Scrolls {
            offsets: [0.0; MAX_SCROLLS],
            count: 0,
        };
        if !self.window.is_null() {
            note_scrolls(
                objc,
                send!(*objc, self.window, "contentView", [] -> Id),
                &mut scrolled,
            );
        }
        let scratch_length = view.len() + 1;
        let scratch = malloc(scratch_length) as *mut u8;
        if scratch.is_null() {
            return Shown::Unavailable;
        }
        let mut builder = Builder {
            objc,
            delegate: self.delegate,
            clicked: self.clicked,
            scratch,
            scratch_length,
            open: [core::ptr::null_mut(); MAX_DEPTH],
            padding: [0.0; MAX_DEPTH],
            count: 0,
            root: core::ptr::null_mut(),
            icon: core::ptr::null_mut(),
        };
        let built = parse_view(view, &mut |item| builder.add(&item));
        let root = builder.root;
        let icon = builder.icon;
        free(scratch as *mut c_void);
        if let Err((line, why)) = built {
            return Shown::Refused { line, why };
        }
        if root.is_null() {
            return Shown::Refused {
                line: 1,
                why: "a view is empty: it starts with a column or a row",
            };
        }

        if !icon.is_null() {
            set_icon(objc, self.application, Some(icon));
        }

        let fresh = self.window.is_null();
        if fresh {
            // Titled, closable, miniaturizable and resizable; buffered backing.
            let window = send!(*objc, class(objc, b"NSWindow\0"), "alloc", [] -> Id);
            let window = send!(
                *objc, window, "initWithContentRect:styleMask:backing:defer:",
                [Rect, u64, u64, i8] -> Id,
                Rect { origin: Point { x: 0.0, y: 0.0 }, size: Size { width: 480.0, height: 240.0 } },
                1u64 | 2 | 4 | 8, 2u64, 0
            );
            // Closing the window must not release it: it is the program's until it says so.
            send!(*objc, window, "setReleasedWhenClosed:", [i8] -> (), 0);
            send!(*objc, window, "setDelegate:", [Id] -> (), self.delegate);
            self.window = window;
        }
        let window = self.window;
        send!(*objc, window, "setTitle:", [Id] -> (), string(objc, title));
        send!(*objc, window, "setContentView:", [Id] -> (), root);
        if scrolled.count > 0 {
            // The lists have to be laid out to be known to be as tall as they are.
            send!(*objc, root, "layoutSubtreeIfNeeded", [] -> ());
            restore_scrolls(objc, root, &scrolled, &mut 0);
        }
        if let Some(focus) = &focus {
            restore_focus(objc, window, root, focus);
        }
        if fresh {
            let fitting = send!(*objc, root, "fittingSize", [] -> Size);
            let size = if sized {
                // Its contents are no reason for it to be smaller than a usable window, or to be
                // bigger than most screens have room for.
                Size {
                    width: clamped(fitting.width, DEFAULT_WIDTH, LIMIT_WIDTH),
                    height: clamped(fitting.height, DEFAULT_HEIGHT, LIMIT_HEIGHT),
                }
            } else {
                fitting
            };
            send!(*objc, window, "setContentSize:", [Size] -> (), size);
            if sized {
                let least = Size {
                    width: MINIMUM_WIDTH,
                    height: MINIMUM_HEIGHT,
                };
                send!(*objc, window, "setContentMinSize:", [Size] -> (), least);
            }
            send!(*objc, window, "center", [] -> ());
            send!(*objc, window, "makeKeyAndOrderFront:", [Id] -> (), core::ptr::null_mut());
            send!(*objc, self.application, "activateIgnoringOtherApps:", [i8] -> (), 1);
            send!(*objc, self.application, "finishLaunching", [] -> ());
        }
        Shown::Done
    }

    // The next thing to tell the program: a request already made, else whatever the window does
    // until it makes one or is gone.
    unsafe fn next_event(&mut self) -> Pending {
        loop {
            let objc = &self.objc;
            let pool = (objc.pool_push)();
            let found = if let Some(event) = queue().pop() {
                if event.event == Event::Changed {
                    // What the field holds now, which is the latest of whatever was typed: a field
                    // that is gone since has nothing to say.
                    let key = &event.key[..event.key_length];
                    let content = if self.window.is_null() {
                        self.window
                    } else {
                        send!(*objc, self.window, "contentView", [] -> Id)
                    };
                    let field = find_field(objc, content, key);
                    if field.is_null() {
                        None
                    } else {
                        let held = send!(*objc, field, "stringValue", [] -> Id);
                        let chars = send!(*objc, held, "UTF8String", [] -> *const u8);
                        let mut length = 0;
                        while !chars.is_null() && *chars.add(length) != 0 {
                            length += 1;
                        }
                        let text: &[u8] = if chars.is_null() {
                            b""
                        } else {
                            core::slice::from_raw_parts(chars, length)
                        };
                        keep_changed(key, text);
                        Some(event)
                    }
                } else {
                    Some(event)
                }
            } else if self.window.is_null() {
                Some(Pending::of(Event::Closed))
            } else {
                let window = self.window;
                // A window that is minimized is not visible, but is not closed either.
                let open = send!(*objc, window, "isVisible", [] -> i8) != 0
                    || send!(*objc, window, "isMiniaturized", [] -> i8) != 0;
                if open {
                    let forever = send!(*objc, class(objc, b"NSDate\0"), "distantFuture", [] -> Id);
                    let event = send!(
                        *objc, self.application, "nextEventMatchingMask:untilDate:inMode:dequeue:",
                        [u64, Id, Id, i8] -> Id, u64::MAX, forever, self.mode, 1
                    );
                    if !event.is_null() {
                        send!(*objc, self.application, "sendEvent:", [Id] -> (), event);
                    }
                    None
                } else {
                    send!(*objc, window, "release", [] -> ());
                    self.window = core::ptr::null_mut();
                    Some(Pending::of(Event::Closed))
                }
            };
            (objc.pool_pop)(pool);
            if let Some(event) = found {
                return event;
            }
        }
    }
}

unsafe fn on_main_thread() -> bool {
    pthread_main_np() != 0
}

// Show the view `view` (its text form, described at the top of this file) in a window titled
// `title`, opening it if it is not open, and return. A new window is a usable size.
pub fn show_view(title: &[u8], view: &[u8]) -> Shown {
    show(title, view, true)
}

fn show(title: &[u8], view: &[u8], sized: bool) -> Shown {
    unsafe {
        if !on_main_thread() {
            return Shown::NotMainThread;
        }
        let Some(gui) = gui() else {
            return Shown::Unavailable;
        };
        let pool = (gui.objc.pool_push)();
        let shown = gui.show(title, view, sized);
        (gui.objc.pool_pop)(pool);
        shown
    }
}

// Wait for the next thing the window has to tell the program. `Closed` when there is no window, or
// this is not the thread to have one on.
fn next_pending() -> Pending {
    unsafe {
        if !on_main_thread() {
            return Pending::of(Event::Closed);
        }
        match (*core::ptr::addr_of_mut!(GUI)).as_mut() {
            Some(gui) => gui.next_event(),
            None => Pending::of(Event::Closed),
        }
    }
}

// [`next_pending`], as the text the program is given.
pub fn next_event() -> Heard {
    Heard::of(&next_pending())
}

// Close the window, if there is one: the next event is then `Closed`.
pub fn close_window() {
    unsafe {
        if !on_main_thread() {
            return;
        }
        if let Some(gui) = (*core::ptr::addr_of_mut!(GUI)).as_mut() {
            if !gui.window.is_null() {
                let pool = (gui.objc.pool_push)();
                send!(gui.objc, gui.window, "close", [] -> ());
                (gui.objc.pool_pop)(pool);
            }
        }
    }
}

// `text` with its escapes written, between `before` and `after`, in a buffer of its own for the
// caller to `free`: the buffer, and how much of it is written.
unsafe fn escaped_into_view(before: &[u8], text: &[u8], after: &[u8]) -> Option<(*mut u8, usize)> {
    let room = before.len() + after.len() + 2 * text.len() + 1;
    let buffer = malloc(room) as *mut u8;
    if buffer.is_null() {
        return None;
    }
    let out = core::slice::from_raw_parts_mut(buffer, room);
    let mut length = 0;
    let mut put = |byte: u8| {
        out[length] = byte;
        length += 1;
    };
    before.iter().for_each(|byte| put(*byte));
    for byte in text {
        match byte {
            b'\\' => {
                put(b'\\');
                put(b'\\');
            }
            b'"' => {
                put(b'\\');
                put(b'"');
            }
            b'\n' => {
                put(b'\\');
                put(b'n');
            }
            b'\t' => {
                put(b'\\');
                put(b't');
            }
            other => put(*other),
        }
    }
    after.iter().for_each(|byte| put(*byte));
    Some((buffer, length))
}

// Open a window titled `title` showing `text` in large type, and wait until it is closed: the
// window's own requests to close it (its close button, Cmd-W, Cmd-Q) are all granted.
pub fn show_window(title: &[u8], text: &[u8]) -> Shown {
    unsafe {
        let Some((view, length)) = escaped_into_view(
            b"column spacing=0 padding=24\n  label \"",
            text,
            b"\" size=32\n",
        ) else {
            return Shown::Unavailable;
        };
        // The window is as big as the text, which is all it has.
        let shown = show(title, core::slice::from_raw_parts(view, length), false);
        free(view as *mut c_void);
        if shown != Shown::Done {
            return shown;
        }
        loop {
            match next_pending().event {
                Event::CloseRequested | Event::QuitRequested => close_window(),
                Event::Closed => return Shown::Done,
                Event::Clicked | Event::Changed | Event::Submitted => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every line of `view`, read.
    fn items(view: &str) -> Result<std::vec::Vec<Item<'_>>, (usize, &'static str)> {
        let mut read = std::vec::Vec::new();
        parse_view(view.as_bytes(), &mut |item| {
            read.push(item);
            Ok(())
        })?;
        Ok(read)
    }

    fn why(view: &str) -> (usize, &'static str) {
        items(view).expect_err(view)
    }

    #[test]
    fn a_view_is_read_a_line_at_a_time_with_its_depth() {
        let read = items(
            "column spacing=4 padding=16\n  label \"Todo\" size=24 bold\n  row\n    checkbox \"a\" checked\n",
        )
        .unwrap();
        let shape: std::vec::Vec<(usize, Kind)> = read.iter().map(|i| (i.depth, i.kind)).collect();
        assert_eq!(
            shape,
            [
                (0, Kind::Column),
                (1, Kind::Label),
                (1, Kind::Row),
                (2, Kind::Checkbox)
            ]
        );
        assert_eq!((read[0].spacing, read[0].padding), (4.0, 16.0));
        assert_eq!(read[1].text, Some(&b"Todo"[..]));
        assert_eq!(
            (read[1].size, read[1].bold, read[1].muted),
            (24.0, true, false)
        );
        assert!(read[3].checked);
        // A container with nothing said has the spacing it is given by default and no padding.
        assert_eq!((read[2].spacing, read[2].padding), (8.0, 0.0));
    }

    #[test]
    fn every_element_and_attribute_is_read() {
        let read = items(
            "column\n  label \"x\" muted strike key=\"k\"\n  button \"b\" key=\"b\"\n  field value=\"v\" placeholder=\"p\" width=220\n  separator\n",
        )
        .unwrap();
        assert!(read[1].muted && read[1].strike);
        assert_eq!(read[2].kind, Kind::Button);
        assert_eq!(read[3].value, Some(&b"v"[..]));
        assert_eq!(read[3].placeholder, Some(&b"p"[..]));
        assert_eq!(read[3].width, 220.0);
        assert_eq!(read[4].kind, Kind::Separator);
    }

    #[test]
    fn blank_lines_are_skipped_and_errors_name_their_line() {
        assert_eq!(items("column\n\n  label \"x\"\n").unwrap().len(), 2);
        assert_eq!(why("column\n  label").0, 2);
        assert_eq!(why("column\n  frob \"x\"").0, 2);
    }

    #[test]
    fn what_cannot_be_read_is_refused_with_a_reason() {
        assert_eq!(
            why("column\n label \"x\"").1,
            "indent each level by two spaces"
        );
        assert_eq!(
            why("column\n  label \"unclosed").1,
            "a quoted text is not closed"
        );
        assert_eq!(
            why("column\n  label").1,
            "this element needs its text in quotes"
        );
        assert_eq!(
            why("column\n  separator \"x\"").1,
            "this element takes no text in quotes, or only one"
        );
        assert_eq!(
            why("column\n  label \"a\" \"b\"").1,
            "this element takes no text in quotes, or only one"
        );
        assert_eq!(
            why("column\n  label \"a\" checked").1,
            "this element has no flag of that name"
        );
        assert_eq!(
            why("column\n  label \"a\" spacing=3").1,
            "this element has no attribute of that name with a number"
        );
        assert_eq!(
            why("column\n  label \"a\" size=big").1,
            "expected a whole number of up to six digits"
        );
        assert_eq!(why("column\n  label \"a\"\"b\"").1, "expected a space");
        assert!(why("frob").1.starts_with("not an element"));
    }

    #[test]
    fn a_text_has_its_escapes_read() {
        let mut room = [0u8; 32];
        let n = unescape(br#"a \"b\" \\ \n\t"#, &mut room).unwrap();
        assert_eq!(&room[..n], b"a \"b\" \\ \n\t");
        assert!(unescape(br"bad \x", &mut room).is_err());
        assert!(unescape(br"trailing \", &mut room).is_err());
    }

    #[test]
    fn events_come_out_in_the_order_they_went_in_and_a_full_queue_drops_the_rest() {
        let mut queue = Queue {
            items: [Pending::of(Event::Closed); 8],
            length: 0,
        };
        assert_eq!(queue.pop(), None);
        queue.push(Pending::of(Event::CloseRequested));
        queue.push(Pending::clicked(b"save"));
        assert_eq!(queue.pop(), Some(Pending::of(Event::CloseRequested)));
        assert_eq!(queue.pop(), Some(Pending::clicked(b"save")));
        assert_eq!(queue.pop(), None);
        for _ in 0..20 {
            queue.push(Pending::of(Event::QuitRequested));
        }
        assert_eq!(queue.length, 8);
    }

    #[test]
    fn an_event_is_a_short_text() {
        let text = |pending: Pending| Heard::of(&pending).text().to_vec();
        assert_eq!(text(Pending::of(Event::CloseRequested)), b"close_requested");
        assert_eq!(text(Pending::of(Event::QuitRequested)), b"quit_requested");
        assert_eq!(text(Pending::of(Event::Closed)), b"closed");
        assert_eq!(text(Pending::clicked(b"add-first")), b"clicked add-first");
        // A key of the longest length is told whole.
        let long = [b'k'; MAX_KEY];
        assert_eq!(
            text(Pending::clicked(&long)).len(),
            "clicked ".len() + MAX_KEY
        );
    }

    #[test]
    fn only_a_column_scrolls() {
        let read = items("column scroll\n  row\n").unwrap();
        assert!(read[0].scroll && !read[1].scroll);
        assert_eq!(
            why("column\n  row scroll").1,
            "this element has no flag of that name"
        );
        assert_eq!(
            why("column\n  label \"x\" scroll").1,
            "this element has no flag of that name"
        );
    }

    #[test]
    fn a_return_in_a_field_is_told_by_its_key() {
        let text = |pending: Pending| Heard::of(&pending).text().to_vec();
        assert_eq!(
            text(Pending::keyed(Event::Submitted, b"new-todo")),
            b"submitted new-todo"
        );
        let long = [b'k'; MAX_KEY];
        assert_eq!(
            text(Pending::keyed(Event::Submitted, &long)).len(),
            "submitted ".len() + MAX_KEY
        );
    }

    #[test]
    fn what_a_field_holds_is_told_whole_and_written_as_a_view_writes_a_text() {
        let told = |key: &[u8], held: &[u8]| unsafe {
            keep_changed(key, held);
            Heard::of(&Pending::keyed(Event::Changed, key))
                .text()
                .to_vec()
        };
        // The one thread these tests share `CHANGED` through is this one, so the events cannot mix.
        assert_eq!(told(b"name", b"Ada"), b"changed name \"Ada\"");
        assert_eq!(told(b"name", b""), b"changed name \"\"");
        assert_eq!(
            told(b"name", b"say \"hi\"\n\\ \t"),
            b"changed name \"say \\\"hi\\\"\\n\\\\ \\t\""
        );
        // A text far longer than a short event holds is not cut.
        let long = [b'x'; 5000];
        assert_eq!(told(b"name", &long).len(), "changed name \"\"".len() + 5000);
    }

    #[test]
    fn a_field_with_a_key_is_read_and_a_key_has_to_be_one() {
        let read = items("column\n  field key=\"name\" value=\"v\"\n").unwrap();
        assert_eq!(read[1].kind, Kind::Field);
        assert_eq!(read[1].key, Some(&b"name"[..]));
        assert_eq!(
            why("column\n  field key=\"two words\"").1,
            "a key is up to 64 letters, digits and - _ . : /"
        );
        // A field without a key is drawn and says nothing.
        assert_eq!(items("column\n  field\n").unwrap()[1].key, None);
    }

    #[test]
    fn typing_in_a_field_is_one_event_until_it_is_heard() {
        let mut queue = Queue {
            items: [Pending::of(Event::Closed); 8],
            length: 0,
        };
        for _ in 0..20 {
            queue.push(Pending::keyed(Event::Changed, b"name"));
        }
        // Keystrokes the program has not heard are the one event, since it reads what the field
        // holds when it hears it.
        assert_eq!(queue.length, 1);
        // Another field is another event, and so is Return, which is not a change of text.
        queue.push(Pending::keyed(Event::Changed, b"other"));
        queue.push(Pending::keyed(Event::Submitted, b"name"));
        assert_eq!(queue.length, 3);
        // Once heard, the next keystroke is an event again.
        assert_eq!(queue.pop(), Some(Pending::keyed(Event::Changed, b"name")));
        queue.push(Pending::keyed(Event::Changed, b"name"));
        assert_eq!(queue.length, 3);
    }

    #[test]
    fn the_root_may_choose_an_icon_and_nothing_else_may() {
        let read = items("column icon=\"✓\"\n  label \"x\"\n").unwrap();
        assert_eq!(read[0].icon, Some("✓".as_bytes()));
        assert_eq!(items("row icon=\"T\"\n").unwrap()[0].icon, Some(&b"T"[..]));
        // Not on a child, and not on a leaf.
        assert_eq!(
            why("column\n  column icon=\"x\"").1,
            "this element has no attribute of that name with a text"
        );
        assert_eq!(
            why("column\n  label \"a\" icon=\"x\"").1,
            "this element has no attribute of that name with a text"
        );
        // A glyph or a short word, not a paragraph and not nothing.
        assert_eq!(
            why("column icon=\"\"").1,
            "an icon is a glyph, or a short word, in up to 16 bytes"
        );
        assert!(why("column icon=\"a word far too long for it\"")
            .1
            .starts_with("an icon is"));
    }

    #[test]
    fn a_window_opens_between_the_default_and_the_limit() {
        assert_eq!(clamped(10.0, DEFAULT_WIDTH, LIMIT_WIDTH), DEFAULT_WIDTH);
        assert_eq!(clamped(600.0, DEFAULT_WIDTH, LIMIT_WIDTH), 600.0);
        assert_eq!(clamped(5000.0, DEFAULT_WIDTH, LIMIT_WIDTH), LIMIT_WIDTH);
        // The smallest a window can be made is below the size it opens at, and well above nothing.
        assert!(MINIMUM_WIDTH < DEFAULT_WIDTH && MINIMUM_HEIGHT < DEFAULT_HEIGHT);
        assert!(MINIMUM_WIDTH >= 200.0 && MINIMUM_HEIGHT >= 120.0);
        assert!(DEFAULT_WIDTH <= LIMIT_WIDTH && DEFAULT_HEIGHT <= LIMIT_HEIGHT);
    }

    #[test]
    fn a_key_is_a_short_word() {
        assert!(is_valid_key(b"add-first"));
        assert!(is_valid_key(b"todo:3/done_1.x"));
        assert!(is_valid_key(&[b'a'; MAX_KEY]));
        assert!(!is_valid_key(b""));
        assert!(!is_valid_key(&[b'a'; MAX_KEY + 1]));
        assert!(!is_valid_key(b"has space"));
        assert!(!is_valid_key(b"quote\""));
        assert!(!is_valid_key("é".as_bytes()));
    }

    #[test]
    fn a_button_has_to_have_a_key_and_a_key_has_to_be_one() {
        assert_eq!(
            why("column\n  button \"b\"").1,
            "a button needs a key to name its clicks"
        );
        let read = items("column\n  button \"b\" key=\"go\"\n").unwrap();
        assert_eq!(read[1].key, Some(&b"go"[..]));
        assert_eq!(
            why("column\n  button \"b\" key=\"two words\"").1,
            "a key is up to 64 letters, digits and - _ . : /"
        );
        // Other elements may name themselves, or not.
        assert_eq!(
            items("column\n  label \"x\" key=\"title\"\n").unwrap()[1].key,
            Some(&b"title"[..])
        );
    }

    #[test]
    fn a_text_put_in_a_view_is_escaped_so_the_reader_reads_it_back() {
        unsafe {
            let (buffer, length) =
                escaped_into_view(b"label \"", b"say \"hi\"\n\\", b"\"").unwrap();
            let written = std::slice::from_raw_parts(buffer, length).to_vec();
            free(buffer as *mut c_void);
            let item = parse_line(&written).unwrap().unwrap();
            let mut room = [0u8; 32];
            let n = unescape(item.text.unwrap(), &mut room).unwrap();
            assert_eq!(&room[..n], b"say \"hi\"\n\\");
        }
    }

    #[test]
    fn a_quote_inside_a_text_does_not_end_it() {
        let read = items("column\n  label \"say \\\"hi\\\"\" bold\n").unwrap();
        assert_eq!(read[1].text, Some(&br#"say \"hi\""#[..]));
        assert!(read[1].bold);
    }
}
