# Between Blood and core

Page logic is Blood: view shapes, wording, sorting, grouping and the order of
steps. `monodrive-core` reads the disk, runs Git and changes files. Listing,
search, the sidebar, servers, Overview, Worktrees, Find Duplicates, Organize
Folder, Batch Rename, Empty Trash, archives, Settings, onboarding, updates, file
changes, Activity, sharing and Markdown work this way; the rest of
`crates/monodrive-desktop` moves over one file at a time, and core's own logic
may later move behind the same calls.

A request goes from the window to a lane, a Blood task of its own, through
`Lanes.send`. The lane runs `answer`, plain code that may block, and posts
finished view types the window only has to show. What every window follows,
such as a server's link, goes to all of them (`Event.for_all`). So nothing on the window's
thread waits, decodes or shapes what grows with the user's files.

- **Asking core.** Page logic calls typed functions such as
  `core.worktree_status(path)`, which need the `Core` service. Each is one
  `Ask` that `bridge/<area>.rs` answers with one core call and core's own type.
  Moving a piece of core to Blood replaces such a function's body, not its
  callers.
- **Stopping.** The window's `Dismiss` cancels a request's run. A call underway
  stops where core looks at its `Progress`, and it and every later one fail
  with `Cancelled`, which ends the lane's work on it. Logic never polls. A scan
  whose findings so far are worth showing takes `Run::scan`'s progress instead:
  `core.Calls.stop` ends it early, and its answer still arrives.
- **Changing files.** An ask that leads to a change holds the finished
  `ops::Request` in Rust under the request's id and answers with what to show.
  `Confirm` carries out that copy. Blood never sends one back.
- **What crosses.** JSON, or a frame of bytes where a reply is large. A folder
  crosses as `Listing`'s packed rows, sorted and grouped by core, and Blood
  words a row's kind and date only when it draws it. A pair is
  a `core.Pair`. In core, give a variant with an unnamed value `wire::unnamed`,
  and a path that may not be UTF-8 `wire::path`; Blood leaves out what
  `core.whole` says it can't act on.
- **Testing.** Logic that only shapes takes core's types and is tested without
  the bridge. Anything with steps runs `answer` over core itself with a layer
  that makes up the home folder, as `ScratchCore` does. Never point one at the
  user's: `XDG_DATA_HOME` wins over `HOME`.

To move a page: add its asks to `core_<area>.blood` and `bridge/<area>.rs`,
write its logic beside its view, route its tasks in `lane.blood`, and delete
the Rust. A new lane is another channel and `fork` in `run_window`, and one
more in `THREADS`: a call into core keeps its thread from Blood's pool.
