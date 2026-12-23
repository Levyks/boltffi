/** Reads the native address of a direct buffer without a JNI round trip. */
@com.oracle.svm.core.annotate.TargetClass(java.nio.Buffer.class)
final class BoltFfiBufferAccess {
    @com.oracle.svm.core.annotate.Alias
    long address;
}

/** A byte buffer owned by Rust and lent to Java until closed. */
final class BoltFfiBuffer implements AutoCloseable {
    private final long address;
    private final long length;
    private final long capacity;
    private final long align;

    BoltFfiBuffer(long address, long length, long capacity, long align) {
        this.address = address;
        this.length = length;
        this.capacity = capacity;
        this.align = align;
        if (address == 0L && length != 0L) {
            throw new RuntimeException("BoltFFI buffer pointer was null with non-zero length");
        }
        if (length < 0L || length > (long) Integer.MAX_VALUE) {
            close();
            throw new RuntimeException("BoltFFI buffer too large for Java byte array");
        }
    }

    /** Takes the buffer described by a thread-local result block. */
    static BoltFfiBuffer receive(org.graalvm.word.Pointer out) {
        // All words are read before the allocation, which may run other code.
        long address = out.readLong(8);
        long length = out.readLong(16);
        long capacity = out.readLong(24);
        long align = out.readLong(32);
        return new BoltFfiBuffer(address, length, capacity, align);
    }

    static byte[] take(org.graalvm.word.Pointer out) {
        return receive(out).take();
    }

    /** Copies the contents and releases the buffer. */
    byte[] take() {
        try {
            return BoltFfiStatic.readNativeBytes(address, length);
        } finally {
            close();
        }
    }

    long address() { return address; }
    int length() { return (int) length; }

    /** Reads contents that are exactly one length-prefixed UTF-8 string. */
    String readString() {
        int size = readSize();
        byte[] scratch = BoltFfiStatic.scratch(size);
        BoltFfiStatic.copyFromNative(address + 4L, scratch, size);
        return new String(scratch, 0, size, java.nio.charset.StandardCharsets.UTF_8);
    }

    /** Reads contents that are exactly one length-prefixed byte array. */
    byte[] readBytes() {
        return BoltFfiStatic.readNativeBytes(address + 4L, readSize());
    }

    private int readSize() {
        int size = length < 4L ? -1 : BoltFfiStatic.readNativeInt(address);
        if (size < 0 || size > length - 4L) {
            throw new IllegalArgumentException("invalid wire length");
        }
        return size;
    }

    @Override
    public void close() {
        if (capacity != 0L) StaticCalls.freeBuffer(address, length, capacity, align);
    }
}

final class BoltFfiStatic {
    private BoltFfiStatic() {}

    static int readNativeInt(long address) {
        return org.graalvm.word.WordFactory.<org.graalvm.word.Pointer>pointer(address).readInt(0);
    }

    private static final int MAX_SCRATCH = 8192;
    private static final ThreadLocal<byte[]> SCRATCH = ThreadLocal.withInitial(() -> new byte[256]);

    /**
     * Returns an array of at least {@code length} bytes with unspecified
     * contents. It is valid only until the next call on the same thread, so
     * callers must finish with it before running any other code.
     */
    static byte[] scratch(int length) {
        if (length > MAX_SCRATCH) return new byte[length];
        byte[] scratch = SCRATCH.get();
        if (scratch.length < length) {
            scratch = new byte[Math.min(MAX_SCRATCH, Math.max(length, scratch.length * 2))];
            SCRATCH.set(scratch);
        }
        return scratch;
    }

    /**
     * Writes a length-prefixed string of ASCII characters at the buffer's
     * position without an intermediate array. Returns false, leaving the
     * position untouched, when the string needs real UTF-8 encoding.
     */
    static boolean writeAscii(java.nio.ByteBuffer buffer, String value) {
        int length = value.length();
        int start = buffer.position();
        if (buffer.remaining() < 4 + length) return false;
        org.graalvm.word.Pointer target = org.graalvm.word.WordFactory.pointer(
            ((BoltFfiBufferAccess) (Object) buffer).address + start
        );
        int index = 0;
        while (index < length) {
            char character = value.charAt(index);
            if (character >= 0x80) return false;
            target.writeByte(4 + index, (byte) character);
            index += 1;
        }
        buffer.putInt(length);
        buffer.position(start + 4 + length);
        return true;
    }

    /**
     * Hands out small direct buffers from a per-thread chunk. Slices are never
     * reused, and each one keeps its chunk alive, so they are as independent as
     * separately allocated buffers at a fraction of the cost.
     */
    private static final class DirectArena {
        private static final int FIRST_CHUNK = 256;
        private static final int LAST_CHUNK = 8192;
        private java.nio.ByteBuffer chunk = java.nio.ByteBuffer.allocateDirect(FIRST_CHUNK);
        private int used;

        java.nio.ByteBuffer allocate(int size) {
            int rounded = (size + 15) & ~15;
            if (chunk.capacity() - used < rounded) {
                int grown = Math.min(LAST_CHUNK, chunk.capacity() * 2);
                if (rounded > grown / 4) return java.nio.ByteBuffer.allocateDirect(size);
                chunk = java.nio.ByteBuffer.allocateDirect(grown);
                used = 0;
            }
            int start = used;
            used = start + rounded;
            return chunk.slice(start, size);
        }
    }

    private static final ThreadLocal<DirectArena> ARENA = ThreadLocal.withInitial(DirectArena::new);

    /** Returns a zeroed direct buffer, like {@code ByteBuffer.allocateDirect}. */
    static java.nio.ByteBuffer allocateDirect(int size) {
        return ARENA.get().allocate(size);
    }

    /** Validates a direct buffer argument and returns its address, or zero when empty. */
    static long address(java.nio.ByteBuffer buffer, int length) {
        if (buffer == null) {
            throw new IllegalArgumentException("BoltFFI direct buffer argument was null");
        }
        if (length < 0) {
            throw new IllegalArgumentException("BoltFFI direct buffer length was negative");
        }
        if (!buffer.isDirect()) {
            throw new IllegalArgumentException("BoltFFI argument was not a direct buffer");
        }
        if (buffer.capacity() < length) {
            throw new IllegalArgumentException("BoltFFI direct buffer capacity was too small");
        }
        return length == 0 ? 0L : ((BoltFfiBufferAccess) (Object) buffer).address;
    }

    /** Keeps a buffer's memory valid until native code has finished with it. */
    static void keepAlive(Object value) {
        java.lang.ref.Reference.reachabilityFence(value);
    }

    /** Pins a primitive array, or returns null when it has no elements. */
    static org.graalvm.nativeimage.PinnedObject pin(Object array) {
        return java.lang.reflect.Array.getLength(array) == 0
            ? null
            : org.graalvm.nativeimage.PinnedObject.create(array);
    }

    static long address(org.graalvm.nativeimage.PinnedObject pin) {
        return pin == null ? 0L : pin.addressOfArrayElement(0).rawValue();
    }

    static long readWord(long pointer, int index) {
        org.graalvm.word.Pointer source = org.graalvm.word.WordFactory.pointer(pointer);
        return source.readLong(index * 8);
    }

    static void writeWord(long pointer, int index, long value) {
        org.graalvm.word.Pointer target = org.graalvm.word.WordFactory.pointer(pointer);
        target.writeLong(index * 8, value);
    }

    static void copyFromNative(long pointer, byte[] target) {
        copyFromNative(pointer, target, target.length);
    }

    static void copyFromNative(long pointer, byte[] target, int length) {
        if (length == 0) return;
        org.graalvm.nativeimage.c.type.CCharPointer source =
            org.graalvm.word.WordFactory.pointer(pointer);
        org.graalvm.nativeimage.c.type.CTypeConversion
            .asByteBuffer(source, length)
            .get(target, 0, length);
    }

    static byte[] readNativeBytes(long pointer, long length) {
        if (length < 0L || length > (long) Integer.MAX_VALUE) {
            throw new IllegalArgumentException("BoltFFI native byte length is out of range");
        }
        byte[] result = new byte[(int) length];
        if (length != 0L) {
            if (pointer == 0L) {
                throw new IllegalStateException("BoltFFI native byte pointer was null");
            }
            copyFromNative(pointer, result);
        }
        return result;
    }

    static byte[] readNativeBytes(long pointer, int length) {
        return readNativeBytes(pointer, (long) length);
    }

    static void writeNativeBytes(long pointer, byte[] bytes) {
        if (bytes.length == 0) return;
        org.graalvm.nativeimage.c.type.CCharPointer target =
            org.graalvm.word.WordFactory.pointer(pointer);
        java.nio.ByteBuffer buffer = org.graalvm.nativeimage.c.type.CTypeConversion
            .asByteBuffer(target, bytes.length)
            .order(java.nio.ByteOrder.nativeOrder());
        buffer.put(bytes);
    }

    static boolean[] readNativeBooleans(long pointer, int length) {
        byte[] raw = readNativeBytes(pointer, length);
        boolean[] values = new boolean[length];
        int index = 0;
        while (index < length) {
            values[index] = raw[index] != 0;
            index += 1;
        }
        return values;
    }

    static short[] readNativeShorts(long pointer, int length) {
        short[] values = new short[length];
        if (length != 0) {
            org.graalvm.nativeimage.c.type.CCharPointer source =
                org.graalvm.word.WordFactory.pointer(pointer);
            org.graalvm.nativeimage.c.type.CTypeConversion
                .asByteBuffer(source, Math.multiplyExact(length, 2))
                .order(java.nio.ByteOrder.nativeOrder())
                .asShortBuffer()
                .get(values);
        }
        return values;
    }

    static int[] readNativeInts(long pointer, int length) {
        int[] values = new int[length];
        if (length != 0) {
            org.graalvm.nativeimage.c.type.CCharPointer source =
                org.graalvm.word.WordFactory.pointer(pointer);
            org.graalvm.nativeimage.c.type.CTypeConversion
                .asByteBuffer(source, Math.multiplyExact(length, 4))
                .order(java.nio.ByteOrder.nativeOrder())
                .asIntBuffer()
                .get(values);
        }
        return values;
    }

    static long[] readNativeLongs(long pointer, int length) {
        long[] values = new long[length];
        if (length != 0) {
            org.graalvm.nativeimage.c.type.CCharPointer source =
                org.graalvm.word.WordFactory.pointer(pointer);
            org.graalvm.nativeimage.c.type.CTypeConversion
                .asByteBuffer(source, Math.multiplyExact(length, 8))
                .order(java.nio.ByteOrder.nativeOrder())
                .asLongBuffer()
                .get(values);
        }
        return values;
    }

    static float[] readNativeFloats(long pointer, int length) {
        float[] values = new float[length];
        if (length != 0) {
            org.graalvm.nativeimage.c.type.CCharPointer source =
                org.graalvm.word.WordFactory.pointer(pointer);
            org.graalvm.nativeimage.c.type.CTypeConversion
                .asByteBuffer(source, Math.multiplyExact(length, 4))
                .order(java.nio.ByteOrder.nativeOrder())
                .asFloatBuffer()
                .get(values);
        }
        return values;
    }

    static double[] readNativeDoubles(long pointer, int length) {
        double[] values = new double[length];
        if (length != 0) {
            org.graalvm.nativeimage.c.type.CCharPointer source =
                org.graalvm.word.WordFactory.pointer(pointer);
            org.graalvm.nativeimage.c.type.CTypeConversion
                .asByteBuffer(source, Math.multiplyExact(length, 8))
                .order(java.nio.ByteOrder.nativeOrder())
                .asDoubleBuffer()
                .get(values);
        }
        return values;
    }
}
