### Fixed

- **On Windows, a path or name argument that is not valid Unicode is refused.** `fs.btrfs` read such an argument (an unpaired UTF-16 surrogate) as the empty path, so the verb went ahead on that instead of refusing. It is now a usage error (exit 2) that names the argument, and nothing is written. `import --recursive` and `import --preserve` refuse a source name, link target or attribute name that is not valid Unicode rather than storing it empty.
