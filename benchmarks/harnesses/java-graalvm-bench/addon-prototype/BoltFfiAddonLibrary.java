package __PACKAGE__;

import java.io.IOException;
import java.io.InputStream;
import java.io.UncheckedIOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.HexFormat;
import java.util.List;
import org.graalvm.nativeimage.Platform;
import org.graalvm.nativeimage.c.CContext;

/** Runs inside native-image: unpacks the static library and tells the linker where it is. */
final class BoltFfiAddonLibrary implements CContext.Directives {
    private static final String ROOT = "/META-INF/boltffi/__LIBRARY__/";
    private String directory;

    @Override
    public List<String> getLibraryPaths() {
        if (directory == null) {
            checkReplacedClasses();
            directory = unpack();
        }
        return List.of(directory);
    }

    @Override
    public List<String> getLibraries() {
        return lines(platform() + "/libraries.txt");
    }

    private static String platform() {
        String os = Platform.includedIn(Platform.WINDOWS.class) ? "windows"
            : Platform.includedIn(Platform.LINUX.class) ? "linux" : "darwin";
        return os + (Platform.includedIn(Platform.AMD64.class) ? "-x86_64" : "-aarch64");
    }

    private static String unpack() {
        String file = Platform.includedIn(Platform.WINDOWS.class) ? "__LIBRARY__.lib" : "lib__LIBRARY__.a";
        try (InputStream archive = open(platform() + "/" + file)) {
            Path directory = Files.createTempDirectory("boltffi-static-");
            Path target = directory.resolve(file);
            // Deleted in reverse order when the image builder exits, after linking.
            directory.toFile().deleteOnExit();
            target.toFile().deleteOnExit();
            Files.copy(archive, target, StandardCopyOption.REPLACE_EXISTING);
            return directory.toString();
        } catch (IOException error) {
            throw new UncheckedIOException(error);
        }
    }

    /** The add-on replaces methods by name, so it must see the exact classes it was made from. */
    private static void checkReplacedClasses() {
        List<String> changed = new ArrayList<>();
        for (String line : lines("classes.txt")) {
            String[] parts = line.split(" ");
            try (InputStream contents = BoltFfiAddonLibrary.class.getResourceAsStream(parts[1])) {
                if (contents == null || !parts[0].equals(sha256(contents.readAllBytes()))) changed.add(parts[1]);
            } catch (IOException error) {
                throw new UncheckedIOException(error);
            }
        }
        if (!changed.isEmpty()) {
            throw new IllegalStateException(
                "The static add-on for __LIBRARY__ was built for a different version of the library. "
                    + "Use the same version for both. Different classes: " + changed);
        }
    }

    static String sha256(byte[] contents) {
        try {
            return HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(contents));
        } catch (java.security.NoSuchAlgorithmException error) {
            throw new IllegalStateException(error);
        }
    }

    private static List<String> lines(String name) {
        try (InputStream contents = open(name)) {
            return new String(contents.readAllBytes(), StandardCharsets.UTF_8).lines().filter(line -> !line.isBlank()).toList();
        } catch (IOException error) {
            throw new UncheckedIOException(error);
        }
    }

    private static InputStream open(String name) {
        InputStream contents = BoltFfiAddonLibrary.class.getResourceAsStream(ROOT + name);
        if (contents == null) {
            throw new IllegalStateException("The static add-on for __LIBRARY__ has no " + name + "; is it the one for this platform?");
        }
        return contents;
    }
}
