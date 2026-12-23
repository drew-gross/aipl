# Effects

A function that reads a file, prints, reads the clock or the keyboard, or runs another program lists what it does after its parameters, and so does every function that calls it:

| effect | for |
|---|---|
| `!prints` | writing to the terminal |
| `!read_files`, `!write_files`, `!list_files` | the file system |
| `!read_stdin` | reading input |
| `!clock` | the time |
| `!execute_program` | running another program |

There are a few more, for the terminal, for reading the keyboard a key at a time and for network requests.

```aipl
fn announce(count: i64) !prints -> i64 {
    print(`{count} items`);
    count
}
```

A function with none of them can be called from anywhere, any number of times. A program is the sum of what its `main` lists.

## Replacing an effect with a stand-in

A test block cannot declare an effect. That is what makes tests safe to run, and a `shim` is how a test checks a function that has one. A `shim` runs a block with the operations of an effect replaced by functions of your own. A stand-in that wants to remember what it was asked to do sets a variable outside the shim, and the shim is then a statement, ending in `;`:

```aipl
fn greet(name: str) !prints {
    print(`hello, {name}`);
}.test({
    mut said: str[] = [];
    shim prints {
        print = |text| { set said.push(text); },
        put = |text| { set said.push(text); },
    } {
        greet("ann");
    };
    assert(said == ["hello, ann"]);
})
```

The shim lists every operation of the effect (`prints` has `print` and `put`), and inside its block the function runs as usual but its operations go to the stand-ins. The same works for every effect: a program can be run against a fake file system, a fixed clock or scripted input, and what it did can be checked without it touching anything.

Some effects have no real implementation at all. `random` is one: a program asks for a number and only a shim, which supplies the generator, can answer.
