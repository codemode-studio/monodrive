# Between Blood and core

The window is Blood: its pages, selection, shortcuts, previews and settings.
What Monodrive does to files belongs in `monodrive-core`, which GPUI's app, and so
Windows, runs too. The operation owner, with its journal, undo, jobs, Trash,
archives and batch renames, is there (see [operations](operations.md)), and so
are the connections to servers (see [remote](remote.md)), the Overview, Git
with its [worktrees](worktrees.md), finding duplicates, Organize, suggested
names, running a search, LocalSend, and the lists of favorites, searches, servers and
recently opened files.

Edits and Linux's desktop integration still decide things in Blood
and ask Rust one system or library call at a time. They're moving back to core an area at a time,
so add no new rules to them in Blood. Until an area has moved, core holds a copy
that GPUI runs, and a fix to one is a fix to both.

A request goes from the window to a lane, a Blood task of its own, through
`Lanes.send`. The lane runs `answer`, plain code that may block, and posts
finished view types the window only has to show. What every window follows,
such as a server's link, goes to all of them (`Event.for_all`). So nothing on the window's
thread waits, decodes or shapes what grows with the user's files.

- **Asking core.** Page logic calls typed functions such as
  `core.worktree_status(path)`, which need the `Core` service. Each is one
  `Ask` that `bridge/<area>.rs` answers with one core call and core's own type.
  Moving a piece back to core replaces such a function's body, not its callers.
- **Stopping.** The window's `Dismiss` cancels a request's run. A call underway
  stops where core looks at its `Progress`, and it and every later one fail
  with `Cancelled`, which ends the lane's work on it, except those that give
  something back, such as stopping a program (`Ask::releases`). Logic never polls. A scan
  whose findings so far are worth showing takes `Run::scan`'s progress instead:
  `core.Calls.stop` ends it early, and its answer still arrives.
- **Changing files.** An ask that leads to a change holds the finished
  `owner.Request` under the request's id (`core.hold`) and answers with what to
  show. `Confirm` carries out that copy, which the window never gets to send back.
- **Running a program.** `core_proc.blood` starts, reads, signals and reaps one.
  Updates go through it, and Blood decides what they mean.
- **Linux.** `core.native` asks `core_linux.blood` first, which answers what
  Linux needs from files, D-Bus and Wayland; Rust there only makes those calls.
- **State lanes share.** What outlives one request sits in
  `LaneMemory`. LocalSend's is an actor on a lane of its own, which keeps what
  the windows show and hears the rest from core through the one blocking `Next`.
- **What crosses.** JSON, or a frame of bytes where a reply is large. A folder
  crosses as `Listing`'s packed rows, sorted and grouped by core, and Blood
  words a row's kind and date only when it draws it. A pair is
  a `core.Pair`. In core, give a variant with an unnamed value `wire::unnamed`,
  and a path that may not be UTF-8 `wire::path`; Blood leaves out what
  `core.whole` says it can't act on.
- **Reading the disk for a rule.** `core_disk.blood` answers for many paths at a
  time, so a rule asks a few times however much it looks at. A file several
  processes change goes through `change_shared`: core holds the file's lock only
  while one write replaces the one it was made from, and `change` runs again on
  what another process wrote first. Nothing in Blood holds a lock.
- **Searching.** The window sends what's typed, and core reads it, runs it and
  keeps it. `search_terms.blood` reads the same language again for the field
  alone: its chips, completions and warnings change with each key.
  `search_parity_tests.blood` holds the two together.
- **Changing files by a rule.** The rule's check and its request are in one
  function in core, `overview::clean`'s way, with nothing read earlier passed in.
- **Testing.** Logic that only shapes takes core's types and is tested without
  the bridge. Anything with steps runs `answer` over core itself with a layer
  that makes up the home folder, as `ScratchCore` does. Never point one at the
  user's: `XDG_DATA_HOME` wins over `HOME`.

To move a page: add its asks to `core_<area>.blood` and `bridge/<area>.rs`,
write its logic beside its view, route its tasks in `lane.blood`, and delete
the Rust. A new lane is another channel and `fork` in `run_window`, and one
more in `THREADS`: a call into core keeps its thread from Blood's pool.

## MCP

`monodrive mcp` is core's server, as in GPUI's app: `monodrive_mcp` runs it and
nothing in Blood takes part. The Agents page lists core's own tools. See
[mcp](mcp.md).
