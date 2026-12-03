# Patched dependencies

- `xattr` 0.2.3 (pulled in by GPUI's HTTP client through `zed-async-tar`)
  uses `libc::ENOATTR`, which libc 0.2.190 removed on Linux and Android.
  This copy uses `ENODATA` there, the value `ENOATTR` always aliased. The only
  change is in `src/sys/mod.rs`. Drop the patch once GPUI moves to xattr 1.x.
