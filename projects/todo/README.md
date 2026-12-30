# todo

A todo list, shown in a window. macOS only. It is a vehicle for building up AIPL's GUI, so what it
does is whatever the window can do so far; [GUI_TODO_APP.md](../../GUI_TODO_APP.md) plans the rest.

```sh
$ ./aipl build main.aipl
wrote main
$ ./main            # opens the list in a window
$ ./main gallery    # opens a window with one of every element, from constants
```

## Usage

```
todo [show | gallery]
```

With no command (or `show`) a window opens with an empty list and a field under it. Type what needs
doing and press Return, or click Add, to add it; each item has a "Remove" button. Its checkboxes are
drawn and do nothing yet, and nothing is saved: the list lasts as long as the window. `gallery`
opens a window of every element instead. The list scrolls when there are more items than fit, and
stays where it was scrolled to when an item is added or removed.

It is written the way the React version is. `todo_app` is a function of the list and of the text in
the field that answers the elements to show, `item` is a component it uses for each row, and what a
button does, or what the field does with what is typed, is written on the element as a closure that
names what it changes, made where the list is and handed down to the components as a callback, as
React hands down a `setTodos`. The field is controlled: it shows the program's `draft`, and
`on_change` writes what is typed back into it:

```
todo.item([mut todos] || { set todos = todos.remove_index(index) })
```

Cmd-W and the close button close the window, and Cmd-Q quits, ending the program with exit 0. The
window's icon, in the Dock and when you Cmd-Tab, is a white check mark on a colored tile
(`gallery`'s is a grid).

Exits 1, after saying why, for a command it does not know.

`elements.aipl` is the `Element` type, the text form the window is given them in, and `click`,
`change` and `submit`, which find the button or field an event names and call its handler; and
`events.aipl` is what the window tells the program (clicks, what a field now holds, Return), with
the loop that grants requests to close.
`./aipl check` runs the project's tests; `./aipl build main.aipl` writes the binary. Build it before
showing the window: `./aipl run` and `--jit` run the program off the main thread, which a window
needs.
