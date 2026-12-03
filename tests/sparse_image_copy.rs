use fs_btrfs_test_support::{
    assert_images_equal, copy_fixture_image, copy_sparse_at, read_image_region, scratch_image,
    write_image_region,
};
use std::fs;
use std::os::unix::fs::MetadataExt;

#[test]
fn copies_keep_the_bytes_and_trailing_holes_and_can_be_written_independently() {
    const MIB: u64 = 1 << 20;
    const SIZE: u64 = 5 * MIB + 7;
    const OFFSET: u64 = 4096;
    let source = scratch_image("sparse-source", SIZE).unwrap();
    let plain = scratch_image("sparse-copy", 8 * MIB).unwrap();
    let embedded = scratch_image("embedded-copy", 8 * MIB).unwrap();
    let expected = scratch_image("expected-embedded", SIZE + OFFSET).unwrap();

    // Include a block of written zeros and bytes crossing the read-buffer
    // boundary, followed by a trailing hole and a partial final block.
    for (at, bytes) in [
        (0, b"head".as_slice()),
        (MIB - 2, b"boundary".as_slice()),
        (2 * MIB, &[0; 4096]),
    ] {
        write_image_region(source.path(), at, bytes).unwrap();
        write_image_region(expected.path(), OFFSET + at, bytes).unwrap();
    }
    write_image_region(plain.path(), 3 * MIB, b"stale").unwrap();
    write_image_region(embedded.path(), 0, b"stale prefix").unwrap();
    write_image_region(embedded.path(), 3 * MIB, b"stale").unwrap();

    // A settled source is eligible for sharing extents.
    fs::File::open(source.path()).unwrap().sync_all().unwrap();
    copy_fixture_image(source.path(), plain.path()).unwrap();
    copy_sparse_at(source.path(), embedded.path(), OFFSET).unwrap();
    assert_images_equal(source.path(), plain.path(), "plain copy");
    assert_images_equal(expected.path(), embedded.path(), "embedded copy");

    if fs::metadata(source.path()).unwrap().blocks() * 512 < SIZE / 2 {
        for copy in [&plain, &embedded] {
            let metadata = fs::metadata(copy.path()).unwrap();
            assert!(metadata.blocks() * 512 < metadata.len() / 2);
        }
    }

    write_image_region(plain.path(), 0, b"edit").unwrap();
    write_image_region(embedded.path(), OFFSET, b"edit").unwrap();
    assert_eq!(read_image_region(source.path(), 0, 4).unwrap(), b"head");
}
