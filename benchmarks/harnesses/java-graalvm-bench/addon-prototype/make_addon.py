"""Derives add-on sources from the JVM and static variants boltffi generates.

Usage: make_addon.py GENERATED_DIR PACKAGE LIBRARY OUTPUT_DIR

The add-on holds only new class names. Every method whose static body differs from
the JVM one becomes a @Substitute that forwards to the static body, so an image
built with the add-on runs the same code as the static variant.
"""
import pathlib
import re
import sys

ANNOTATE = "com.oracle.svm.core.annotate."


def skip_token(text, i):
    """Returns the end of the comment or literal starting at i, or i."""
    if text.startswith("//", i):
        return text.find("\n", i)
    if text.startswith("/*", i):
        return text.index("*/", i) + 2
    if text[i] in "\"'":
        quote, i = text[i], i + 1
        while text[i] != quote:
            i += 2 if text[i] == "\\" else 1
        return i + 1
    return i


def split(text):
    """Splits a class body or file into declarations: [(header, body or None)]."""
    result, start, i = [], 0, 0
    while i < len(text):
        end = skip_token(text, i)
        if end != i:
            i = end
            continue
        if text[i] == ";":
            result.append((text[start:i].strip(), None))
            start = i + 1
        elif text[i] == "{":
            open_, depth = i, 0
            while True:
                end = skip_token(text, i)
                if end != i:
                    i = end
                    continue
                depth += {"{": 1, "}": -1}.get(text[i], 0)
                if depth == 0:
                    break
                i += 1
            header = text[start:open_].strip()
            if "=" not in unannotated(header):
                result.append((header, text[open_ + 1 : i]))
                start = i + 1
        i += 1
    return result


def plain(header):
    header = re.sub(r"/\*.*?\*/|//[^\n]*", "", header, flags=re.S)
    return " ".join(header.split())


def unannotated(header):
    return re.sub(r"@[\w.]+(\([^)]*\))? ?", "", plain(header))


def types(directory):
    found = {}
    for path in sorted(directory.glob("*.java")):
        for header, body in split(path.read_text(encoding="utf-8")):
            match = re.search(r"\b(?:class|interface|enum|record) (\w+)", plain(header))
            if match and body is not None:
                found[match[1]] = (header, body)
    return found


def signature(header):
    """Method identity: name and parameter types, ignoring `native` and names."""
    header = unannotated(header)
    match = None if "=" in header else re.search(r"(\w+)\((.*)\)", header)
    if not match:
        return None
    depth, parts, current = 0, [], ""
    for character in match[2]:
        depth += {"<": 1, ">": -1}.get(character, 0)
        if character == "," and depth == 0:
            parts.append(current)
            current = ""
        else:
            current += character
    parts = [part.strip() for part in parts + [current] if part.strip()]
    if any(" " not in part for part in parts):
        return None  # enum constants
    return match[1], tuple(part.rsplit(" ", 1)[0] for part in parts), tuple(
        part.rsplit(" ", 1)[1] for part in parts
    )


def rewrite(body):
    """Points a static body at the add-on's names for what only it has."""
    body = re.sub(r"\bNative\.", "BoltFfiAddonNative.", body)
    if "BoltFfiBuffer __boltffi_result" in body:
        body = body.replace("DirectVectorCodec.read", "BoltFfiAddonVectors.read")
        body = body.replace("new WireReader(__boltffi_result)", "BoltFfiAddonVectors.reader(__boltffi_result)")
    return body


def main():
    generated, package, library, output = sys.argv[1:]
    generated, output = pathlib.Path(generated), pathlib.Path(output)
    folder = pathlib.Path(*package.split("."))
    jvm, static = types(generated / "jvm" / folder), types(generated / "graalvm" / folder)
    out, report = [], []

    for name in sorted(static.keys() - jvm.keys()):
        header, body = static[name]
        if name == "StaticCalls":
            header = "@org.graalvm.nativeimage.c.CContext(BoltFfiAddonLibrary.class)\n" + header
        out.append(f"{header} {{{body}}}")

    native = static["Native"][1]
    native = re.sub(r"\bNative\b(?=[(.])", "BoltFfiAddonNative", native)
    # The JVM class already initializes itself on first use; a second static
    # initializer would add a second check to every call.
    native, removed = re.subn(r"^\s*static \{\s*ensureInitialized\(\);\s*\}", "", native)
    assert removed == 1
    out.append(f"final class BoltFfiAddonNative {{{native}}}")

    # Members only the static helpers have move to a class of their own.
    known = {signature(h)[:2] for h, b in split(jvm["DirectVectorCodec"][1]) if b and signature(h)}
    vectors = [f"{h} {{{b}}}" for h, b in split(static["DirectVectorCodec"][1])
               if b and signature(h) and signature(h)[:2] not in known]
    vectors = "\n".join(vectors).replace("return readRecords(", "return DirectVectorCodec.readRecords(")
    out.append("final class BoltFfiAddonVectors {\n" + vectors + """
    static WireReader reader(BoltFfiBuffer lent) {
        return new WireReader(BoltFfiStatic.readNativeBytes(lent.address(), lent.length()));
    }
}""")

    targets = []
    for name in sorted(jvm.keys() & static.keys()):
        substitutes, bodies, fields = [], [], set()
        ours = {signature(h)[:2]: (h, b) for h, b in split(static[name][1]) if signature(h) and "(" in plain(h)}
        for header, body in split(jvm[name][1]):
            identity = signature(header)
            if not identity or plain(header).startswith("static {"):
                continue
            method, _, arguments = identity
            replacement = ours.get(identity[:2])
            if replacement is None or replacement[1] is None:
                continue
            if body is not None and " ".join(body.split()) == " ".join(replacement[1].split()):
                continue
            if name == "Native" and body is not None:
                continue
            declared = re.sub(r"\bnative ", "", unannotated(header))
            returns = "" if re.search(r"\bvoid " + method, declared) else "return "
            call = ", ".join(arguments)
            if name == "Native":
                forward = f"{returns}BoltFfiAddonNative.{method}({call});"
            elif name == "WireWriter":
                fields.add(f"@{ANNOTATE}Alias private java.nio.ByteBuffer buffer;")
                fields.add(f"@{ANNOTATE}Alias native void writeInt(int value);")
                fields.add(f"@{ANNOTATE}Alias native void writeBytes(byte[] value);")
                forward = replacement[1].strip()
            else:
                # Substitutions may not contain lambdas, so the body lives outside.
                instance = "static " not in declared
                parameters = re.search(r"\((.*)\)", declared)[1]
                receiver = f"{name} self" if instance else ""
                self = f"({name}) (Object) this" if instance else ""
                kept = re.sub(r"\b(public|private|protected|static|final) ", "", declared)
                before, after = kept.split(method + "(", 1)
                tail = after[after.rindex(")"):]
                text = rewrite(replacement[1]).replace("this.", "self.")
                text = re.sub(r"(?<![.\w])(writeToDirectBuffer\()", r"self.\1", text)
                text = re.sub(r"(?<![.\w])STRUCT_SIZE", f"{name}.STRUCT_SIZE", text)
                if "BoltFfiAddonNative." in text:
                    # Runs the JVM class's initializer, which starts the static library.
                    text = "\n        Native.ensureInitialized();" + text
                if not instance and "->" not in text:
                    forward = text.strip()
                    substitutes.append(f"@{ANNOTATE}Substitute\n    {declared} {{\n        {forward}\n    }}")
                    continue
                bodies.append(f"static {before}{method}({', '.join(filter(None, [receiver, parameters]))}{tail} {{{text}}}")
                forward = f"{returns}BoltFfiAddon{name}.{method}({', '.join(filter(None, [self, call]))});"
            substitutes.append(f"@{ANNOTATE}Substitute\n    {declared} {{\n        {forward}\n    }}")
        if substitutes:
            report.append((name, len(substitutes)))
            targets.append(name)
            members = "\n\n    ".join(sorted(fields) + substitutes)
            out.append(f"@{ANNOTATE}TargetClass({name}.class)\nfinal class Target_{name} {{\n    {members}\n}}")
        if bodies:
            out.append(f"final class BoltFfiAddon{name} {{\n" + "\n\n".join(bodies) + "\n}")

    # The static library is part of the executable, so nothing is loaded.
    load = next(h for h, _ in split(jvm["BoltFFINativeRuntime"][1]) if signature(h) and signature(h)[0] == "load")
    out.append(f"@{ANNOTATE}TargetClass(BoltFFINativeRuntime.class)\nfinal class Target_BoltFFINativeRuntime {{\n"
               f"    @{ANNOTATE}Substitute\n    {plain(load)} {{\n        BoltFfiAddonNative.ensureInitialized();\n    }}\n}}")
    targets.append("BoltFFINativeRuntime")

    directory = output / "src" / folder
    directory.mkdir(parents=True, exist_ok=True)
    imports = "import java.util.concurrent.atomic.*;\nimport java.util.concurrent.*;\n"
    (directory / "BoltFfiAddon.java").write_text(f"package {package};\n\n{imports}\n" + "\n\n".join(out) + "\n", encoding="utf-8")
    template = (pathlib.Path(__file__).parent / "BoltFfiAddonLibrary.java").read_text(encoding="utf-8")
    template = template.replace("__PACKAGE__", package).replace("__LIBRARY__", library)
    (directory / "BoltFfiAddonLibrary.java").write_text(template, encoding="utf-8")
    (output / "targets.txt").write_text("\n".join(targets) + "\n", encoding="utf-8")
    for name, count in report:
        print(f"{name}: {count} methods replaced")


main()
