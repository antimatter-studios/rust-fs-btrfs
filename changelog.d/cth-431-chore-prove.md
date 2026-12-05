### Added

- `chore prove` runs every task the Linux CI jobs run (lint, the script tests, unit, tools, hole-prealloc, fixtures, the suite, images, new-kernel, the staged CLI and semver) one after another, keeps going after a failure, and ends with a verdict naming each task and its log. A script test fails when a Linux CI command has no task in `prove`.
