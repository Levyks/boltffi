final class BoltFfiStatic {
    @FunctionalInterface
    interface BufferFree {
        void free(long pointer, long length, long capacity, long align);
    }

    @FunctionalInterface
    interface BufferEncode {
        void encode(
            org.graalvm.nativeimage.c.type.CCharPointer data,
            long length,
            org.graalvm.nativeimage.c.type.CCharPointer out
        );
    }

    private BoltFfiStatic() {}

    static org.graalvm.nativeimage.c.type.CCharPointer pointer(
        org.graalvm.nativeimage.PinnedObject pin
    ) {
        return pin.addressOfArrayElement(0);
    }

    static org.graalvm.nativeimage.c.type.CCharPointer nullPointer() {
        return org.graalvm.word.WordFactory.nullPointer();
    }

    static long address(org.graalvm.nativeimage.PinnedObject pin) {
        return pin.addressOfArrayElement(0).rawValue();
    }

    static long[] encodeBuffer(byte[] bytes, BufferEncode encoder) {
        if (bytes == null) {
            throw new RuntimeException("BoltFFI byte array return was null");
        }
        long[] fields = new long[4];
        org.graalvm.nativeimage.PinnedObject outPin =
            org.graalvm.nativeimage.PinnedObject.create(fields);
        org.graalvm.nativeimage.PinnedObject dataPin = null;
        try {
            org.graalvm.nativeimage.c.type.CCharPointer data = nullPointer();
            if (bytes.length != 0) {
                dataPin = org.graalvm.nativeimage.PinnedObject.create(bytes);
                data = pointer(dataPin);
            }
            encoder.encode(data, (long) bytes.length, pointer(outPin));
        } finally {
            outPin.close();
            if (dataPin != null) dataPin.close();
        }
        return fields;
    }

    static long readWord(long pointer, int index) {
        return org.graalvm.nativeimage.c.type.CTypeConversion
            .asByteBuffer(
                org.graalvm.word.WordFactory.pointer(pointer + (long) index * 8L),
                8
            )
            .order(java.nio.ByteOrder.nativeOrder())
            .getLong(0);
    }

    static void writeWord(long pointer, int index, long value) {
        org.graalvm.nativeimage.c.type.CTypeConversion
            .asByteBuffer(
                org.graalvm.word.WordFactory.pointer(pointer + (long) index * 8L),
                8
            )
            .order(java.nio.ByteOrder.nativeOrder())
            .putLong(0, value);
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
            org.graalvm.nativeimage.c.type.CCharPointer source =
                org.graalvm.word.WordFactory.pointer(pointer);
            org.graalvm.nativeimage.c.type.CTypeConversion
                .asByteBuffer(source, (int) length)
                .get(result);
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

    static byte[] readDirect(java.nio.ByteBuffer buffer, int length) {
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
        byte[] copy = new byte[length];
        if (length != 0) {
            java.nio.ByteBuffer source = buffer.duplicate();
            source.clear();
            source.limit(length);
            source.get(copy);
        }
        return copy;
    }

    static byte[] copyDirectAll(java.nio.ByteBuffer buffer) {
        if (buffer == null) {
            throw new IllegalArgumentException("BoltFFI direct buffer argument was null");
        }
        if (!buffer.isDirect()) {
            throw new IllegalArgumentException("BoltFFI argument was not a direct buffer");
        }
        int capacity = buffer.capacity();
        byte[] copy = new byte[capacity];
        if (capacity != 0) {
            java.nio.ByteBuffer source = buffer.duplicate();
            source.clear();
            source.get(copy);
        }
        return copy;
    }

    static void writeDirect(java.nio.ByteBuffer buffer, byte[] bytes) {
        if (bytes.length == 0) return;
        java.nio.ByteBuffer target = buffer.duplicate();
        target.clear();
        target.put(bytes);
    }

    static void writeDirect(java.nio.ByteBuffer buffer, int length, byte[] bytes) {
        if (length == 0) return;
        java.nio.ByteBuffer target = buffer.duplicate();
        target.clear();
        target.limit(length);
        target.put(bytes, 0, length);
    }

    static byte[] readBuffer(
        long pointer,
        long length,
        long capacity,
        long align,
        BufferFree free
    ) {
        if (pointer == 0L) {
            if (length != 0L) {
                throw new RuntimeException(
                    "BoltFFI buffer pointer was null with non-zero length"
                );
            }
            return new byte[0];
        }
        if (length < 0L || length > (long) Integer.MAX_VALUE) {
            free.free(pointer, length, capacity, align);
            throw new RuntimeException("BoltFFI buffer too large for Java byte array");
        }
        byte[] result = new byte[(int) length];
        if (length != 0L) {
            org.graalvm.nativeimage.c.type.CCharPointer source =
                org.graalvm.word.WordFactory.pointer(pointer);
            org.graalvm.nativeimage.c.type.CTypeConversion
                .asByteBuffer(source, (int) length)
                .get(result);
        }
        free.free(pointer, length, capacity, align);
        return result;
    }
}
