### Fixed

- **`read -o`, `xattr -o` and `export --replace` no longer overwrite the image
  they read.** A destination that is the image, under its own name or through a
  symlink or hard link, is refused with exit 1. `-o` creates `FILE.partial`
  itself and stops when that name is taken, so it no longer empties a file or
  link already there. An image whose name is not valid text is opened under its
  own name.
