"""Packs the JVM jar and the add-on jar as a library author would publish them.

Usage: pack_addon.py JVM_CLASSES ADDON_DIR PACKAGE LIBRARY PLATFORM ARCHIVE [SYSTEM_LIBRARY...]
"""
import hashlib
import pathlib
import sys
import zipfile

jvm, addon, package, library, platform, archive, *system = sys.argv[1:]
jvm, addon, archive = pathlib.Path(jvm), pathlib.Path(addon), pathlib.Path(archive)
folder = pathlib.Path(*package.split("."))


def add_tree(jar, root):
    for path in sorted(root.rglob("*")):
        if path.is_file():
            jar.write(path, path.relative_to(root).as_posix())


with zipfile.ZipFile(addon / f"{library}.jar", "w", zipfile.ZIP_DEFLATED) as jar:
    add_tree(jar, jvm)

classes = "".join(
    f"{hashlib.sha256((jvm / folder / f'{name}.class').read_bytes()).hexdigest()} /{folder.as_posix()}/{name}.class\n"
    for name in (addon / "targets.txt").read_text().split()
)
with zipfile.ZipFile(addon / f"{library}-native-static-{platform}.jar", "w", zipfile.ZIP_DEFLATED) as jar:
    add_tree(jar, addon / "classes")
    root = f"META-INF/boltffi/{library}"
    jar.writestr(f"{root}/classes.txt", classes)
    jar.writestr(f"{root}/{platform}/libraries.txt", "\n".join(system) + "\n")
    jar.write(archive, f"{root}/{platform}/{archive.name}")
    # The JVM jar's own metadata may ask for its dynamic library; it is not needed.
    jar.writestr(f"META-INF/native-image/{package}/{library}-native-static/native-image.properties",
                 "Args = -H:+UnlockExperimentalVMOptions -H:ExcludeResources=native/.*\n")
