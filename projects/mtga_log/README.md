# mtga_log

Lists the matches recorded in the log Magic: The Gathering Arena writes while it runs: when each
was first logged and its id. That is all it reads so far.

```sh
$ ./aipl run
+------------------------+--------------------------------------+
| Started                | Match id                             |
+========================+======================================+
| 1/2/2026 9:47:21 PM    | 5b0f4c52-0000-0000-0000-000000000001 |
| 1/3/2026 8:00:00 AM    | 5b0f4c52-0000-0000-0000-000000000002 |
+------------------------+--------------------------------------+
```

## Usage

```
mtga_log [Player.log]
```

With no argument it reads `~/Library/Logs/Wizards Of The Coast/MTGA/Player.log`.

A match is found from the log's `MatchGameRoomStateChangedEvent` entries: the time is the one in the
first entry that mentions it, and the id is on the line after the entry's header.

Build a native binary with `./aipl build main.aipl`, and run the project's checks with
`./aipl check`.
