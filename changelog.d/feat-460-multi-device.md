### Added

- **Multi-device Btrfs volumes open through the layers.**
  `BtrfsVolume::open_with_devices` joins the device table into core's
  `JoinedSource`, `PrimitiveAPI::devices` reports the `DeviceMap`, and a
  file whose extent spans devices walks, reads and materializes across them.
