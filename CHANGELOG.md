# Changelog

Each release has a `## vX.Y.Z - YYYY-MM-DD` section: the release workflow requires it and
publishes it as the release notes. Changes waiting for a release go under `## Unreleased`.

## v0.4.0 - 2026-12-17

Changes:

- `pack` replaces libzstd with zstd-codec 0.11 (safe Rust). Output is independent
  of libzstd version, CPU and thread count. dpkg-deb levels 1-2 use Fast, 3-8
  Better, 9-12 Best, 13-19 Strong (long-distance matches, up to 4 threads) and
  20-22 Max. For zstd, `pack` reads all of `data.tar` into memory before compression.

  At `-z19`, four Bastion packages (43 to 226 MB) took a few seconds each to
  compress. Their total size fell by 6% compared with libzstd `-19`, though one
  package grew by 10%.
- rsalloc, a Rust port of mimalloc, replaces jemalloc in the static musl binary
  and the system allocator in all other builds.

## v0.3.1 - 2026-12-01

Changes:

- `install`: for a dependency with several staged alternatives, none installed, the plan
  takes one it holds anyway (requested, or needed by another planned package, including
  through an alternative settled later) rather than the first one. Otherwise it passes
  over the alternatives that would bring a conflict into the plan with the packages they
  surely need, and prefers the one most other such dependencies also list. A product
  depending on one database backend no longer also gets the first backend a shared
  package lists.
- `install`: the staged providers of a virtual name count as alternatives, where only
  the first one did; an installed one is upgraded from the stage, like an installed
  package of that name.

## v0.3.0 - 2026-12-01

Changes:

- `stage --sysusers FILE`: data.tar records by name the accounts a sysusers.d file
  declares with a fixed ID, so a file the rules give to such an ID goes to the account of
  that name on the target, and to the declared ID where the account does not exist yet.
- `stage --tree-hook CMD`: runs `CMD <package> <tree>` on each package tree in the
  fakeroot session, before the tree is checked and archived, to set owners and modes
  from one place for every package.
- Built with Rust 1.100.1 and updated dependencies. The crates no longer declare a
  minimum Rust version: the supported toolchain is the one `rust-toolchain.toml` pins.

## v0.2.0 - 2026-10-20

Breaking:

- `DEBBUILD_RS_STRIP_NATIVE_ONLY` and `strip-nondeterminism --native-only` are gone:
  a format without a native handler no longer falls back to the real tools.
- `strip-nondeterminism -T`: a malformed file ends the run with strip-nondeterminism's
  exit status (255, or another one for some files, such as 25 for a zip archive too
  short), where it was 1.
- `strip-nondeterminism --pyc DIR` with `-T` normalizes the other files under DIR too,
  as strip-nondeterminism would if it walked directories; without `-T` it still takes
  only the .pyc files.

Changes:

- `stage`, `strip-nondeterminism`: every format strip-nondeterminism normalizes is
  native: ar archives (off by default, as there), U-Boot legacy images, bFLT
  executables, Java modules, Python zip applications, cpio archives (odc, newc,
  binary) and Zip64 archives join gzip, zip, jar, PNG, gettext and javadoc.
  `dh_strip_nondeterminism` no longer runs debhelper's helper; `strip-nondeterminism`
  runs the real tool only without `-T` or with `--clamp-timestamp`.
- `stage`, `strip-nondeterminism`: the existing handlers match strip-nondeterminism
  on more inputs: zip archives read from their end record (prepended data, Zip64,
  unreadable members left alone), directory entries from their local header, empty
  members written stored, extra fields, `.pk3`/`.zhfst`/`.codadef` names; jar
  manifests' `Built-By:` lines, signed jars and javac leftovers; gettext revisions,
  javadoc `<html lang>` lines; timestamps out of a field's range.
- `stage`, `strip-nondeterminism`: where strip-nondeterminism has a bug, the correct
  behaviour is kept and listed in the README ("Differences from strip-nondeterminism"):
  failing files are left as they were, fields too small for the timestamp fail the
  file, malformed zip extra fields keep their bytes, large PNG date chunks are
  normalized, jar members named `0` are kept, among others.
- `stage`, `strip-nondeterminism`: a file reached twice (given twice, under two hard
  links, through overlapping directories) is read again only after its first write
  finishes, preventing truncation. A handler panic fails the run. Nested jars are
  normalized up to 32 levels deep; deeper nesting fails the archive.
- `strip-nondeterminism`: `--normalizers` is native, with strip-nondeterminism's
  semantics and errors (`+ar` enables the ar handler), checked with `-t` before any
  operand; `-T` takes negative timestamps.
- `strip-nondeterminism -T`: directory operands are walked, every regular file going
  through detection under each of its names, symbolic links not followed (`-t` with a
  directory is an error); `--exclude GLOB` (repeatable, matched against file names)
  leaves files alone. `--pyc --normalizers=+ar -T "$SOURCE_DATE_EPOCH" DIR` replaces
  `add-determinism DIR`.

## v0.1.0 - 2026-10-19

First release.

- `stage`: build a source package's binary packages into staged trees, running its
  `debian/rules` as dpkg-buildpackage does, with `debbuild-rs` as `dh_builddeb`. Trees
  are checked as dpkg-deb --build checks them, record their epoch (`staged.info`), and
  are published atomically under a lock of the output. `--check-build-deps` runs
  dpkg-checkbuilddeps first.
- `pack`: staged trees into .deb files, byte for byte those of dpkg-deb, at the epoch
  each tree was staged with.
- `install`: staged packages into a root, the way dpkg does, honouring dpkg's
  `path-exclude`/`path-include` filters. `--dry-run [--json]` shows what it would do
  with each package and why; `--reinstall`, `--conffiles=keep|replace` and
  `--force-overwrite` (all three: `--force`).
- `check`: compare `debbuild-rs install` with `dpkg -i` on overlays of a root.
- `diff-stage`: validate two staged trees and list every difference between the .deb
  files `pack` makes of them, or (`--install`) the files `install` leaves.
- `inspect`: validate staged trees and list their packages.
- Relationship fields are parsed as strictly as dpkg parses them.
- Static release binaries for x86_64 and aarch64, reproducible from the source.
- The commands reading staged trees and `stage` publishing them take turns through
  OUTDIR/.<dir>.publish.lock: a reader sees one generation of OUTDIR/<dir> whole, and
  the publish waits for the readers at hand, never they for a build.
- `pack` looks conffiles up in data.tar as dpkg-deb --build looks them up on disk: through
  symlinked parent directories (resolved within the file tree), `..` after them, and a
  trailing slash following the last one.
- `install` parses each relationship field with dpkg's rules for it: a staged package
  with alternatives in Breaks, Conflicts, Provides or Replaces, a non-exact Provides, or
  any invalid relationship field is refused, naming its control file. The status file is
  read as dpkg reads it: what dpkg refuses there is an error naming the file and package,
  what it only warns about is a warning on stderr.
- `install` records a package's content digest (var/lib/debbuild-rs/<package>.sha256)
  when its unpack completes, and removes it before the files change: a package whose
  configure failed is compared with the content left on disk, so restaging the
  previously installed content reinstalls it instead of only configuring it again.
- `stage`: `dh_strip_nondeterminism` is native, with the output of debhelper's: gzip,
  zip, jar, PNG, gettext and javadoc files are normalized without strip-nondeterminism;
  the formats it does not cover go through debhelper's helper when it is installed.
- `strip-nondeterminism`: strip-nondeterminism's command line on the same handlers.
- Python bytecode, as add-determinism 0.7.3 normalizes it: `strip-nondeterminism --pyc`
  for .pyc files and the .pyc files under directories, `dh_strip_nondeterminism` for those
  of the package trees with `DEBBUILD_RS_STRIP_PYC` set.
- `stage`, `strip-nondeterminism`: jars whose deflated members strip-nondeterminism
  rewrites (the manifest, javadoc pages, nested jars) are normalized natively, those
  members compressed again with flate2: the same contents as strip-nondeterminism's,
  other compressed bytes.
- The native strip-nondeterminism and add-determinism handlers process files in parallel,
  with the warnings and outcome of processing them in order; `pack` packs the small trees
  of a source in parallel. The release binaries allocate with jemalloc.
