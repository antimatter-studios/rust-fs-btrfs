### Fixed

- **`chore staticlib` fails when the C ABI symbol check fails.** The check's result was ignored, so an archive missing functions its headers declare was copied to `dist/` and the task succeeded. The task now fails, and copies no archive, when the check refuses the archive or cannot run.
