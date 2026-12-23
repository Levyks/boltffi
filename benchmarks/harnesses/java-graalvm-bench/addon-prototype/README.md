# Add-on jar prototype

Lets a consumer add the static library next to the normal JVM jar instead of
swapping jars. `make_addon.py` derives it from the two variants `boltffi pack`
already generates; a real version would be emitted by the generator.

- `Target_*` classes replace the native methods, plus every wrapper whose static
  body differs, through `@Substitute`. All new classes have their own names.
- `BoltFfiAddonLibrary` unpacks the archive while the image builds and returns
  its folder from `CContext.Directives.getLibraryPaths()`, a public API.
- The build stops when the JVM jar is not the one the add-on was made from, or
  when the add-on is for another platform.
- On a JVM nothing loads the add-on's classes.

Build the normal images with `run-bench` first, then run `build-addon.sh` or
`build-addon.ps1`, and `compare.py ../build` to time it against the static
variant.

Not covered: macOS, module path (both jars share a package), two add-ons for
different platforms on one class path, and Gradle or Maven publishing.
