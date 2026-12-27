# mtga_log

Parses the log Magic: The Gathering Arena writes while it runs. Not started yet: for now it only
counts the lines of the file it is given.

```sh
$ ./aipl run
1234 lines
```

## Usage

With no argument it reads `~/Library/Logs/Wizards Of The Coast/MTGA/Player.log`.

```
mtga_log [Player.log]
```

Build a native binary with `./aipl build main.aipl`, and run the project's checks with
`./aipl check`.
