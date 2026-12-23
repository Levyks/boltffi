package io.example.ffibench;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Times every FFI shape BoltFFI supports from Java. The same source runs
 * against the JNI and the GraalVM static binding.
 *
 * <p>Usage: {@code BenchMain check | train | run [filter]}
 */
public final class BenchMain {
    interface Loop {
        long run(int iterations);
    }

    /** {@code operations} is how many crossings one loop iteration performs. */
    record Scenario(String name, int operations, Loop loop) {}

    private static final long BATCH_NANOS = 8_000_000L;
    private static final int BATCHES = 7;
    private static final int CALLBACKS = 100;
    private static final int STREAM_ITEMS = 512;

    static volatile long sink;

    private static final List<Scenario> SCENARIOS = new ArrayList<>();

    private static void add(String name, Loop loop) {
        add(name, 1, loop);
    }

    private static void add(String name, int operations, Loop loop) {
        SCENARIOS.add(new Scenario(name, operations, loop));
    }

    static final class JavaHandler implements Handler {
        long notified;

        @Override public int compute(int value) { return value + 1; }
        @Override public void notify(long value) { notified += value; }
        @Override public String label(String value) { return value; }
        @Override public Optional<Integer> maybe(int value) { return Optional.of(value); }
        @Override public Point transform(Point point) { return point; }
        @Override public int[] values(int[] values) { return values; }
        @Override public int checked(int value) { return value; }
    }

    static final class JavaAsyncHandler implements AsyncHandler {
        @Override public CompletableFuture<Integer> compute(int value) {
            return CompletableFuture.completedFuture(value + 1);
        }
        @Override public CompletableFuture<String> echo(String value) {
            return CompletableFuture.completedFuture(value);
        }
    }

    private static String repeat(int length) {
        return "x".repeat(length);
    }

    private static byte[] bytes(int length) {
        byte[] values = new byte[length];
        for (int i = 0; i < length; i++) values[i] = (byte) (i * 31 + 7);
        return values;
    }

    private static int[] ints(int length) {
        int[] values = new int[length];
        for (int i = 0; i < length; i++) values[i] = i;
        return values;
    }

    private static void drainInts(EventBus bus, StreamSubscription<Integer> stream) {
        bus.emitInts(STREAM_ITEMS);
        int received = 0;
        while (received < STREAM_ITEMS) received += stream.popBatch(STREAM_ITEMS).size();
    }

    private static void register() {
        final String small = "hello";
        final String accented = "ol\u00e1 \u4e16\u754c \ud83d\ude00";
        final String text1k = repeat(1024);
        final byte[] bytes64 = bytes(64);
        final byte[] bytes4k = bytes(4096);
        final byte[] bytes64k = bytes(65536);
        final int[] ints16 = ints(16);
        final int[] ints10k = ints(10_000);
        final double[] doubles1k = new double[1000];
        final List<String> strings = Arrays.asList("alpha", "beta", "gamma", "delta");
        final List<int[]> nested = Arrays.asList(ints(4), ints(4), ints(4));
        final Map<String, Integer> map = new HashMap<>();
        for (int i = 0; i < 8; i++) map.put("key" + i, i);
        final List<Point> points = new ArrayList<>();
        for (int i = 0; i < 100; i++) points.add(new Point(i, -i));
        final Point point = new Point(1.5, 2.5);
        final Profile profile = new Profile("name", ints(8), Optional.of(3), point);

        add("primitive/noop", n -> { for (int i = 0; i < n; i++) FfiBench.noop(); return n; });
        add("primitive/add_i32", n -> { int s = 0; for (int i = 0; i < n; i++) s += FfiBench.addI32(i, 1); return s; });
        add("primitive/bool", n -> { int s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoBool((i & 1) == 0) ? 1 : 0; return s; });
        add("primitive/i8", n -> { int s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoI8((byte) i); return s; });
        add("primitive/u16", n -> { int s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoU16((short) i); return s; });
        add("primitive/i64", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoI64(i); return s; });
        add("primitive/f32", n -> { float s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoF32(i); return (long) s; });
        add("primitive/add_f64", n -> { double s = 0; for (int i = 0; i < n; i++) s += FfiBench.addF64(i, 1); return (long) s; });
        add("primitive/eight_args", n -> { double s = 0; for (int i = 0; i < n; i++) s += FfiBench.mixEight(i, i, i, true, i, i, i, (short) i); return (long) s; });

        add("string/echo_5", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoString(small).length(); return s; });
        add("string/echo_unicode", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoString(accented).length(); return s; });
        add("string/echo_1k", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoString(text1k).length(); return s; });
        add("string/input_5", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.stringLength(small); return s; });
        add("string/output_1k", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.makeString(1024).length(); return s; });
        add("bytes/echo_64", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoBytes(bytes64)[63]; return s; });
        add("bytes/echo_4k", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoBytes(bytes4k)[63]; return s; });
        add("bytes/echo_64k", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoBytes(bytes64k)[63]; return s; });
        add("bytes/input_4k", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.bytesLength(bytes4k); return s; });
        add("bytes/output_4k", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.makeBytes(4096).length; return s; });

        add("vec/i32_echo_16", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoI32Vec(ints16)[3]; return s; });
        add("vec/i32_echo_10k", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoI32Vec(ints10k)[3]; return s; });
        add("vec/i32_input_16", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.firstI32(ints16); return s; });
        add("vec/i32_input_10k", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.firstI32(ints10k); return s; });
        add("vec/f64_input_1k", n -> { double s = 0; for (int i = 0; i < n; i++) s += FfiBench.firstF64(doubles1k); return (long) s; });
        add("vec/strings_4", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoStringVec(strings).size(); return s; });
        add("vec/nested_3x4", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoNestedVec(nested).size(); return s; });
        add("vec/map_8", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoMap(map).size(); return s; });
        add("vec/points_100", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoPoints(points).size(); return s; });

        add("record/direct_echo", n -> { double s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoPoint(point).x(); return (long) s; });
        add("record/direct_two_args", n -> { double s = 0; for (int i = 0; i < n; i++) s += FfiBench.addPoints(point, point).x(); return (long) s; });
        add("record/method", n -> { double s = 0; for (int i = 0; i < n; i++) s += point.lengthSquared(); return (long) s; });
        add("record/static_method", n -> { double s = 0; for (int i = 0; i < n; i++) s += Point.origin().x(); return (long) s; });
        add("record/mut_method", n -> { double s = 0; for (int i = 0; i < n; i++) s += point.scale(2).x(); return (long) s; });
        add("record/encoded_echo", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoProfile(profile).samples().length; return s; });
        add("record/encoded_mut_method", n -> { long s = 0; for (int i = 0; i < n; i++) s += profile.rename(small).name().length(); return s; });

        add("enum/unit", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoMode(Mode.SLOW).ordinal(); return s; });
        add("enum/data", n -> { Shape v = new Shape.Circle(2.0); long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoShape(v) == null ? 0 : 1; return s; });

        add("option/i32_some", n -> { Optional<Integer> v = Optional.of(1234); long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoOptionalI32(v).get(); return s; });
        add("option/i32_none", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoOptionalI32(Optional.empty()).isPresent() ? 1 : 0; return s; });
        add("option/string", n -> { Optional<String> v = Optional.of(small); long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoOptionalString(v).get().length(); return s; });
        add("option/point", n -> { Optional<Point> v = Optional.of(point); double s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoOptionalPoint(v).get().x(); return (long) s; });

        add("result/i32_ok", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.divide(i, 3); return s; });
        add("result/i32_err", n -> { long s = 0; for (int i = 0; i < n; i++) { try { s += FfiBench.divide(i, 0); } catch (RuntimeException e) { s++; } } return s; });
        add("result/void_ok", n -> { for (int i = 0; i < n; i++) FfiBench.checkPositive(i); return n; });
        add("result/string_ok", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.describe(i).length(); return s; });
        add("result/point_ok", n -> { double s = 0; for (int i = 0; i < n; i++) s += FfiBench.tryPoint(i).x(); return (long) s; });

        add("builtin/duration", n -> { java.time.Duration v = java.time.Duration.ofSeconds(3, 9); long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoDuration(v).getNano(); return s; });
        add("builtin/system_time", n -> { java.time.Instant v = java.time.Instant.ofEpochSecond(3, 900); long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoSystemTime(v).getNano(); return s; });
        add("custom/email", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.echoEmail("a@b.c").length(); return s; });

        final Counter counter = new Counter(1);
        add("class/new_close", n -> { for (int i = 0; i < n; i++) new Counter(i).close(); return n; });
        add("class/get", n -> { long s = 0; for (int i = 0; i < n; i++) s += counter.get(); return s; });
        add("class/void_arg", n -> { for (int i = 0; i < n; i++) counter.add(0); return n; });
        add("class/static", n -> { long s = 0; for (int i = 0; i < n; i++) s += Counter.accepts(i) ? 1 : 0; return s; });
        add("class/as_argument", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.readCounter(counter); return s; });
        add("class/string", n -> { long s = 0; for (int i = 0; i < n; i++) s += counter.name().length(); return s; });
        add("class/point", n -> { double s = 0; for (int i = 0; i < n; i++) s += counter.position().x(); return (long) s; });
        add("class/option", n -> { long s = 0; for (int i = 0; i < n; i++) s += counter.maybe().get(); return s; });
        add("class/result", n -> { long s = 0; for (int i = 0; i < n; i++) s += counter.tryGet(); return s; });

        add("closure/i32_once", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.applyClosure(v -> v + 1, i); return s; });
        add("closure/i32_x100", CALLBACKS, n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.applyClosureRepeated(v -> v + 1, CALLBACKS); return s; });
        add("closure/string", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.applyStringClosure(v -> v, small).length(); return s; });
        add("closure/point", n -> { double s = 0; for (int i = 0; i < n; i++) s += FfiBench.applyPointClosure(v -> v, point).x(); return (long) s; });

        final JavaHandler handler = new JavaHandler();
        final Dispatcher dispatcher = new Dispatcher(handler);
        add("callback/pass_handler", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.invokeHandler(handler, i); return s; });
        add("callback/i32", CALLBACKS, n -> { long s = 0; for (int i = 0; i < n; i++) s += dispatcher.compute(CALLBACKS); return s; });
        add("callback/void", CALLBACKS, n -> { for (int i = 0; i < n; i++) dispatcher.notify(CALLBACKS); return n; });
        add("callback/string", CALLBACKS, n -> { long s = 0; for (int i = 0; i < n; i++) s += dispatcher.label(CALLBACKS); return s; });
        add("callback/option", CALLBACKS, n -> { long s = 0; for (int i = 0; i < n; i++) s += dispatcher.maybe(CALLBACKS); return s; });
        add("callback/point", CALLBACKS, n -> { double s = 0; for (int i = 0; i < n; i++) s += dispatcher.transform(CALLBACKS); return (long) s; });
        add("callback/i32_vec_16", CALLBACKS, n -> { long s = 0; for (int i = 0; i < n; i++) s += dispatcher.values(CALLBACKS); return s; });
        add("callback/result", CALLBACKS, n -> { long s = 0; for (int i = 0; i < n; i++) s += dispatcher.checked(CALLBACKS); return s; });
        add("callback/rust_thread_x1000", 1000, n -> { long s = 0; for (int i = 0; i < n; i++) s += dispatcher.computeOnThread(1000); return s; });

        final Transformer transformer = FfiBench.makeTransformer();
        add("rust_trait/i32", n -> { long s = 0; for (int i = 0; i < n; i++) s += transformer.compute(i); return s; });
        add("rust_trait/string", n -> { long s = 0; for (int i = 0; i < n; i++) s += transformer.label(small).length(); return s; });
        add("rust_trait/point", n -> { double s = 0; for (int i = 0; i < n; i++) s += transformer.transform(point).x(); return (long) s; });

        final JavaAsyncHandler asyncHandler = new JavaAsyncHandler();
        add("async/i32", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.asyncAdd(i, 1).join(); return s; });
        add("async/string", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.asyncEcho(small).join().length(); return s; });
        add("async/point", n -> { double s = 0; for (int i = 0; i < n; i++) s += FfiBench.asyncPoint(point).join().x(); return (long) s; });
        add("async/result", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.asyncDivide(i, 3).join(); return s; });
        add("async/method", n -> { long s = 0; for (int i = 0; i < n; i++) s += counter.asyncGet().join(); return s; });
        add("async/callback_i32", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.invokeAsyncHandler(asyncHandler, i).join(); return s; });
        add("async/callback_string", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.invokeAsyncHandlerEcho(asyncHandler, small).join().length(); return s; });
        add("async/thread_wake", n -> { long s = 0; for (int i = 0; i < n; i++) s += FfiBench.asyncWake(i).join(); return s; });

        final EventBus ints = new EventBus();
        final StreamSubscription<Integer> intStream = ints.ints();
        add("stream/i32_batch_x512", STREAM_ITEMS, n -> { for (int i = 0; i < n; i++) drainInts(ints, intStream); return n; });
        final EventBus single = new EventBus();
        final StreamSubscription<Integer> singleStream = single.ints();
        add("stream/i32_pop_one", n -> { long s = 0; for (int i = 0; i < n; i++) { single.emitInts(1); s += singleStream.popBatch(1).size(); } return s; });
        final EventBus pointBus = new EventBus();
        final StreamSubscription<Point> pointStream = pointBus.points();
        add("stream/point_batch_x512", STREAM_ITEMS, n -> { long s = 0; for (int i = 0; i < n; i++) { pointBus.emitPoints(STREAM_ITEMS); s += pointStream.popBatch(STREAM_ITEMS).size(); } return s; });
        final EventBus messageBus = new EventBus();
        final StreamSubscription<Message> messageStream = messageBus.messages();
        add("stream/message_batch_x512", STREAM_ITEMS, n -> { long s = 0; for (int i = 0; i < n; i++) { messageBus.emitMessages(STREAM_ITEMS); s += messageStream.popBatch(STREAM_ITEMS).size(); } return s; });
        final EventBus callbackBus = new EventBus();
        final AtomicInteger delivered = new AtomicInteger();
        final StreamSubscription<Integer> callbackStream = callbackBus.intsCallback(v -> delivered.incrementAndGet());
        LIVE.add(callbackStream);
        add("stream/i32_callback_x512", STREAM_ITEMS, n -> {
            for (int i = 0; i < n; i++) {
                delivered.set(0);
                callbackBus.emitInts(STREAM_ITEMS);
                while (delivered.get() < STREAM_ITEMS) Thread.onSpinWait();
            }
            return n;
        });
    }

    /** Keeps push subscriptions reachable for the process lifetime. */
    private static final List<Object> LIVE = new ArrayList<>();

    private static void expect(Object expected, Object actual) {
        if (!Objects.deepEquals(expected, actual)) {
            throw new AssertionError("expected " + expected + " but got " + actual);
        }
    }

    private static void check() {
        for (int length : new int[] {0, 1, 63, 64, 65, 200, 255, 256, 257, 511, 512, 513, 4095, 4096, 70_000}) {
            expect(repeat(length), FfiBench.echoString(repeat(length)));
            expect(length, FfiBench.makeString(length).length());
            expect(length, FfiBench.stringLength(repeat(length)));
            expect(bytes(length), FfiBench.echoBytes(bytes(length)));
            expect(length, FfiBench.bytesLength(bytes(length)));
            expect(ints(length), FfiBench.echoI32Vec(ints(length)));
            if (length > 0) expect(9.5, FfiBench.firstF64(filled(length, 9.5)));
        }
        String mixed = "ol\u00e1\u0000 \u4e16\u754c \ud83d\ude00";
        // Small encoded values travel in a 256-byte block; cover both sides of the cutoff.
        for (int length = 244; length <= 260; length++) {
            String text = repeat(length);
            expect(text, FfiBench.echoString(text));
            expect(bytes(length), FfiBench.echoBytes(bytes(length)));
            expect(Optional.of(text), FfiBench.echoOptionalString(Optional.of(text)));
            expect(text, FfiBench.applyStringClosure(v -> FfiBench.echoString(v), text));
        }
        expect("", FfiBench.applyStringClosure(v -> "", "x"));
        expect(mixed, FfiBench.echoString(mixed));
        expect("lone ? end", FfiBench.echoString("lone \ud83d end"));
        for (int i = -300; i <= 70_000; i += 97) {
            expect((byte) i, FfiBench.echoI8((byte) i));
            expect((short) i, FfiBench.echoU16((short) i));
            expect((float) i, FfiBench.echoF32(i));
        }
        expect(true, FfiBench.echoBool(true));
        expect(false, FfiBench.echoBool(false));
        expect(Long.MIN_VALUE, FfiBench.echoI64(Long.MIN_VALUE));
        expect(-3, FfiBench.addI32(-1, -2));
        expect(1 + 2 + 3.5 + 1 + 5 + 6 + 7.25 - 8, FfiBench.mixEight(1, 2, 3.5, true, 5, 6, 7.25, (short) -8));
        expect(Arrays.asList("a", "", mixed), FfiBench.echoStringVec(Arrays.asList("a", "", mixed)));
        expect(3, FfiBench.echoNestedVec(Arrays.asList(ints(1), ints(0), ints(5))).size());
        expect(Map.of("a", 1, "b", 2), FfiBench.echoMap(Map.of("a", 1, "b", 2)));

        Point point = new Point(1.5, -2.5);
        expect(point, FfiBench.echoPoint(point));
        expect(new Point(3, -5), FfiBench.addPoints(point, point));
        expect(new Point(3, -5), point.scale(2));
        expect(8.5, point.lengthSquared());
        expect(new Point(0, 0), Point.origin());
        List<Point> points = new ArrayList<>();
        for (int i = 0; i < 300; i++) points.add(new Point(i, -i));
        expect(points, FfiBench.echoPoints(points));
        expect(new ArrayList<Point>(), FfiBench.echoPoints(new ArrayList<>()));
        Profile profile = new Profile(mixed, ints(5), Optional.of(3), point);
        expect(profile, FfiBench.echoProfile(profile));
        expect("renamed", profile.rename("renamed").name());

        expect(Mode.SLOW, FfiBench.echoMode(Mode.SLOW));
        expect(new Shape.Circle(2.5), FfiBench.echoShape(new Shape.Circle(2.5)));
        expect(new Shape.Label(mixed), FfiBench.echoShape(new Shape.Label(mixed)));
        expect(Optional.of(-7), FfiBench.echoOptionalI32(Optional.of(-7)));
        expect(Optional.empty(), FfiBench.echoOptionalI32(Optional.empty()));
        expect(Optional.of("x"), FfiBench.echoOptionalString(Optional.of("x")));
        expect(Optional.empty(), FfiBench.echoOptionalString(Optional.empty()));
        expect(Optional.of(point), FfiBench.echoOptionalPoint(Optional.of(point)));

        expect(-3, FfiBench.divide(-9, 3));
        expectFailure(() -> FfiBench.divide(1, 0));
        FfiBench.checkPositive(1);
        expectFailure(() -> FfiBench.checkPositive(-1));
        expect("positive", FfiBench.describe(1));
        expectFailure(() -> FfiBench.describe(-1));
        expect(new Point(4, 4), FfiBench.tryPoint(4));
        expect(java.time.Duration.ofSeconds(3, 9), FfiBench.echoDuration(java.time.Duration.ofSeconds(3, 9)));
        expect(java.time.Instant.ofEpochSecond(3, 900), FfiBench.echoSystemTime(java.time.Instant.ofEpochSecond(3, 900)));
        expect("a@b.c", FfiBench.echoEmail("a@b.c"));

        try (Counter counter = new Counter(5)) {
            counter.add(6);
            expect(11, counter.get());
            expect("counter", counter.name());
            expect(new Point(1, 2), counter.position());
            expect(Optional.of(11), counter.maybe());
            expect(11, counter.tryGet());
            expect(11, FfiBench.readCounter(counter));
            expect(11, counter.asyncGet().join());
        }

        expect(8, FfiBench.applyClosure(v -> v + 1, 7));
        expect(repeat(3000), FfiBench.applyStringClosure(v -> v, repeat(3000)));
        expect(new Point(2, 3), FfiBench.applyPointClosure(p -> new Point(p.x() + 1, p.y() + 1), new Point(1, 2)));

        JavaHandler handler = new JavaHandler();
        expect(3, FfiBench.invokeHandler(handler, 2));
        try (Dispatcher dispatcher = new Dispatcher(handler)) {
            expect(6, dispatcher.compute(3));
            dispatcher.notify(4);
            expect(6L, handler.notified);
            expect(10, dispatcher.label(2));
            expect(3, dispatcher.maybe(3));
            expect(3.0, dispatcher.transform(3));
            expect(32, dispatcher.values(2));
            expect(3, dispatcher.checked(3));
            expect(6, dispatcher.computeOnThread(3));
            expect(3, dispatcher.computeThenPark(2));
        }
        try (Dispatcher failing = new Dispatcher(new FailingHandler())) {
            expect(0, failing.compute(3));
            expect(0, failing.checked(3));
            expect(0, failing.values(1));
        }

        Transformer transformer = FfiBench.makeTransformer();
        expect(6, transformer.compute(5));
        expect(mixed, transformer.label(mixed));
        expect(point, transformer.transform(point));

        expect(3, FfiBench.asyncAdd(1, 2).join());
        expect(mixed, FfiBench.asyncEcho(mixed).join());
        expect(point, FfiBench.asyncPoint(point).join());
        expect(3, FfiBench.asyncDivide(9, 3).join());
        expectFailure(() -> FfiBench.asyncDivide(9, 0).join());
        expect(9, FfiBench.asyncWake(9).join());
        expect(10, FfiBench.invokeAsyncHandler(new JavaAsyncHandler(), 9).join());
        expect(mixed, FfiBench.invokeAsyncHandlerEcho(new JavaAsyncHandler(), mixed).join());

        try (EventBus bus = new EventBus()) {
            StreamSubscription<Integer> numbers = bus.ints();
            StreamSubscription<Point> pointStream = bus.points();
            StreamSubscription<Message> messages = bus.messages();
            bus.emitInts(300);
            List<Integer> received = numbers.popBatch(300);
            expect(300, received.size());
            expect(299, received.get(299));
            bus.emitPoints(3);
            expect(new Point(2, 2), pointStream.popBatch(8).get(2));
            bus.emitMessages(40);
            expect(new Message("event", 39), messages.popBatch(64).get(39));
        }
        checkThreads();
        System.out.println("CHECK_OK");
    }

    /** Every shape must keep its results apart across platform and virtual threads. */
    private static void checkThreads() {
        List<Thread> threads = new ArrayList<>();
        java.util.Queue<Throwable> failures = new java.util.concurrent.ConcurrentLinkedQueue<>();
        for (int i = 0; i < 1200; i++) {
            final int seed = i;
            Runnable work = () -> {
                try (Dispatcher dispatcher = new Dispatcher(new JavaHandler())) {
                    for (int round = 0; round < 40; round++) {
                        String text = "thread " + seed + " round " + round;
                        Point point = new Point(seed, round);
                        expect(text, FfiBench.echoString(text));
                        expect(point, FfiBench.echoPoint(point));
                        // Callbacks run inside a call and make calls of their own.
                        expect(text, FfiBench.applyStringClosure(v -> FfiBench.echoString(v), text));
                        expect(new Point(2 * seed, 2 * round),
                            FfiBench.applyPointClosure(p -> FfiBench.addPoints(p, p), point));
                        expect(Optional.of(seed), FfiBench.echoOptionalI32(Optional.of(seed)));
                        expect(seed, FfiBench.divide(seed * 3, 3));
                        expect(ints(seed % 50), FfiBench.echoI32Vec(ints(seed % 50)));
                        if (round % 10 == 0) {
                            expect(6, dispatcher.computeOnThread(3));
                            expect(seed + 1, FfiBench.asyncAdd(seed, 1).join());
                            Thread.yield();
                        }
                    }
                } catch (Throwable failure) {
                    failures.add(failure);
                }
            };
            threads.add(i % 40 == 0 ? new Thread(work) : Thread.ofVirtual().unstarted(work));
        }
        threads.forEach(Thread::start);
        for (Thread thread : threads) {
            try {
                thread.join();
            } catch (InterruptedException interrupted) {
                throw new AssertionError(interrupted);
            }
        }
        if (!failures.isEmpty()) throw new AssertionError(failures.size() + " threads failed", failures.peek());
    }

    static final class FailingHandler implements Handler {
        private static RuntimeException failure() { return new IllegalStateException("expected"); }
        @Override public int compute(int value) { throw failure(); }
        @Override public void notify(long value) { throw failure(); }
        @Override public String label(String value) { throw failure(); }
        @Override public Optional<Integer> maybe(int value) { throw failure(); }
        @Override public Point transform(Point point) { throw failure(); }
        @Override public int[] values(int[] values) { throw failure(); }
        @Override public int checked(int value) { throw failure(); }
    }

    private static double[] filled(int length, double value) {
        double[] values = new double[length];
        Arrays.fill(values, value);
        return values;
    }

    private static void expectFailure(Runnable action) {
        try {
            action.run();
        } catch (RuntimeException expected) {
            return;
        }
        throw new AssertionError("expected a failure");
    }

    private static int calibrate(Loop loop, long target) {
        int iterations = 1;
        while (true) {
            long start = System.nanoTime();
            sink = loop.run(iterations);
            long elapsed = Math.max(1, System.nanoTime() - start);
            if (elapsed >= target / 2) {
                return (int) Math.max(1, Math.min(1L << 30, iterations * target / elapsed));
            }
            iterations = (int) Math.min(1L << 30, iterations * Math.min(16L, Math.max(2L, target / elapsed)));
        }
    }

    public static void main(String[] args) {
        String mode = args.length > 0 ? args[0] : "run";
        if (mode.equals("check")) {
            // Returns from main on purpose: attached Rust threads must not block exit.
            check();
            return;
        }
        String filter = args.length > 1 ? args[1] : "";
        register();
        for (Scenario scenario : SCENARIOS) {
            if (!scenario.name().contains(filter)) continue;
            int iterations = calibrate(scenario.loop(), BATCH_NANOS);
            if (mode.equals("train")) {
                sink = scenario.loop().run(iterations);
                continue;
            }
            double[] samples = new double[BATCHES];
            for (int batch = 0; batch < BATCHES; batch++) {
                long start = System.nanoTime();
                sink = scenario.loop().run(iterations);
                samples[batch] = (double) (System.nanoTime() - start) / iterations / scenario.operations();
            }
            Arrays.sort(samples);
            System.out.printf(Locale.ROOT, "RESULT,%s,%.3f%n", scenario.name(), samples[BATCHES / 2]);
        }
        System.exit(0);
    }
}
