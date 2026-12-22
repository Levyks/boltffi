package com.example.graalvm;

import java.util.Arrays;

public final class ExampleConsumer {
    private ExampleConsumer() {}

    private static void check(boolean condition, String message) {
        if (!condition) {
            throw new AssertionError(message);
        }
    }

    public static void main(String[] args) {
        check(Example.addI32(2, 40) == 42, "addI32");
        check(Example.addI32(Integer.MAX_VALUE, 1) == Integer.MIN_VALUE, "addI32 wrap");
        check(!Example.echoBool(true), "echoBool true");
        check(Example.echoBool(false), "echoBool false");
        check(Example.echoI8((byte) -5) == (byte) -5, "echoI8");
        check(Example.echoU8((byte) 0xFF) == (byte) 0xFF, "echoU8");
        check(Example.echoI64(Long.MIN_VALUE) == Long.MIN_VALUE, "echoI64");
        check(
            Double.doubleToLongBits(Example.echoF64(Double.NaN))
                == Double.doubleToLongBits(Double.NaN),
            "echoF64 NaN"
        );

        String unicodeWithNul = "olá\u0000boltffi";
        check(Example.echoString(unicodeWithNul).equals(unicodeWithNul), "echoString");
        check(Example.concatStrings("left", "right").equals("left:right"), "concatStrings");
        byte[] bytes = new byte[] {0, 1, 0x7f, (byte) 0x80, (byte) 0xff};
        check(Arrays.equals(Example.echoBytes(bytes), bytes), "echoBytes");
        check(Example.echoBytes(new byte[0]).length == 0, "echoBytes empty");
        Example.refresh();

        System.out.println("GRAALVM_EXAMPLE_OK");
    }
}
