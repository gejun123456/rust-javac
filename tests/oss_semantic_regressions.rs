use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::Path,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);

fn check_compile_and_run(class: &str, source: &str, accepted: bool, run: bool, versions: &[u32]) {
    for &version in versions {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "rust-oss-reg-{}-{stamp}-{}",
            std::process::id(),
            NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let source_file = dir.join(format!("{class}.java"));
        fs::write(&source_file, source).unwrap();

        let rust_out = dir.join("rust");
        let mut config = CompilerConfig::new();
        config.java_version = version;
        config.source_files = vec![source_file.to_string_lossy().into_owned()];
        config.output_dir = rust_out.to_string_lossy().into_owned();
        let rust_res = compile(config);
        assert_eq!(
            rust_res.is_ok(),
            accepted,
            "rusty-javac Java {version} expected accepted={accepted}, got {rust_res:?}\n{source}"
        );

        if let Ok(home) = std::env::var("JAVA_HOME") {
            let javac_out = dir.join("javac");
            fs::create_dir(&javac_out).unwrap();
            let native = Command::new(Path::new(&home).join("bin/javac.exe"))
                .args(["-encoding", "UTF-8", "-proc:none", "--release", &version.to_string(), "-d"])
                .arg(&javac_out)
                .arg(&source_file)
                .output()
                .unwrap();
            assert_eq!(
                native.status.success(),
                accepted,
                "javac Java {version} expected accepted={accepted}, stderr={}\n{source}",
                String::from_utf8_lossy(&native.stderr)
            );
            if accepted && run {
                let exec = |cp: &Path| {
                    let out = Command::new(Path::new(&home).join("bin/java.exe"))
                        .args(["-Xverify:all", "-cp"])
                        .arg(cp)
                        .arg(class)
                        .output()
                        .unwrap();
                    assert!(
                        out.status.success(),
                        "java -Xverify:all failed ({cp:?}, Java {version}): stderr={}\nstdout={}",
                        String::from_utf8_lossy(&out.stderr),
                        String::from_utf8_lossy(&out.stdout)
                    );
                    String::from_utf8_lossy(&out.stdout).into_owned()
                };
                assert_eq!(exec(&rust_out), exec(&javac_out), "runtime output mismatch for Java {version}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn private_nest_default_constructor_uses_nest_bridge() {
    check_compile_and_run(
        "NestDefaultCtor",
        r#"
public class NestDefaultCtor {
    private static class Base {
        String tag() { return "base"; }
    }
    private static class Child extends Base {
    }
    public static void main(String[] args) {
        System.out.println(new Child().tag());
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn temp_local_slots_cleared_after_assignment_and_increment() {
    check_compile_and_run(
        "GcTempClear",
        r#"
import java.lang.ref.WeakReference;
public class GcTempClear {
    static WeakReference<Object> makeAndForget() {
        Object ref = new Object();
        WeakReference<Object> weak = new WeakReference<>(ref);
        ref = null;
        int n = 1;
        n--;
        if (n != 0) throw new AssertionError();
        return weak;
    }
    public static void main(String[] args) {
        WeakReference<Object> weak = makeAndForget();
        for (int i = 0; i < 30 && weak.get() != null; i++) {
            System.gc();
            byte[] pressure = new byte[256 * 1024];
            if (pressure.length == 0) System.out.println("never");
        }
        System.out.println(weak.get() == null ? "collected" : "pinned");
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn nested_deferred_invocation_relaxes_unbound_target_vars() {
    check_compile_and_run(
        "NestedDeferredToArray",
        r#"
import java.util.Arrays;
public class NestedDeferredToArray {
    static <E> E[] toArray(E[] arr, Class<E> cls) {
        return Arrays.stream(arr).toArray(n -> (E[]) java.lang.reflect.Array.newInstance(cls, n));
    }
    public static void main(String[] args) {
        String[] res = toArray(new String[] { "a", "b" }, String.class);
        System.out.println(res.length + ":" + res[0] + res[1]);
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn unpaired_utf16_surrogates_survive_bytecode_constant_pool() {
    check_compile_and_run(
        "UnpairedSurrogates",
        r#"
import java.lang.annotation.*;
public class UnpairedSurrogates {
    @Retention(RetentionPolicy.RUNTIME)
    @interface Tag {
        String value() default "\uD800";
    }
    static final String LOW = "\uDC00";
    @Tag("\uD801x\uDC02")
    static class Holder {}
    public static void main(String[] args) {
        String high = "\uD800";
        String low = LOW;
        String anno = Holder.class.getAnnotation(Tag.class).value();
        System.out.println(high.length() + ":" + (int) high.charAt(0));
        System.out.println(low.length() + ":" + (int) low.charAt(0));
        System.out.println(anno.length() + ":" + (int) anno.charAt(0) + ":" + (int) anno.charAt(2));
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn erased_object_target_skips_bogus_checkcast() {
    check_compile_and_run(
        "ErasedObjectTarget",
        r#"
import java.util.function.BiFunction;
public class ErasedObjectTarget {
    static <T, U, R> BiFunction<T, U, R> adapt(BiFunction<? super T, ? super U, ? extends R> fn) {
        return fn::apply;
    }
    public static void main(String[] args) {
        BiFunction<Object, Object, Object> f = adapt((a, b) -> a + ":" + b);
        System.out.println(f.apply("x", 42));
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn anonymous_postinc_capture_and_non_anonymous_inner_fields() {
    check_compile_and_run(
        "AnonCaptureFields",
        r#"
import java.util.HashMap;
public class AnonCaptureFields {
    static class Base {
        final int v;
        Base(int v) { this.v = v; }
    }
    static class Outer {
        static class InnerMap extends HashMap<String, Object> {
            final int id = 7;
        }
    }
    public static void main(String[] args) {
        final int[] idx = { 1 };
        int val$like = 99;
        int start = 0;
        Base b = new Base(idx[start++] + 1) {
            int bump() { return v + val$like + idx[0]++; }
        };
        Outer.InnerMap m = new Outer.InnerMap();
        m.put("k", b.v + ":" + new Base(1).v + ":" + idx[0]);
        System.out.println(m.id + ":" + m.get("k") + ":" + val$like + ":" + start);
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn raw_generic_member_inner_does_not_emit_malformed_signature() {
    check_compile_and_run(
        "RawGenericMemberInner",
        r#"
import java.lang.reflect.Type;
public class RawGenericMemberInner {
    public class Generic<T> {
        public class Thing {}
    }
    @SuppressWarnings("rawtypes")
    public class Sub extends Generic.Thing {
        public Sub(Generic g) { g.super(); }
    }
    public static void main(String[] args) {
        Type t = Sub.class.getGenericSuperclass();
        System.out.println(t != null);
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn diamond_overloaded_constructors_pick_most_specific() {
    check_compile_and_run(
        "DiamondOverloadedCtors",
        r#"
import java.util.*;
import java.util.concurrent.Callable;
public class DiamondOverloadedCtors {
    static class Holder<T, R> {
        final String kind;
        Holder(Callable<R> c) { kind = "callable"; }
        Holder(Collection<? extends Callable<R>> cs) { kind = "collection"; }
    }
    static class Sub<E extends Exception> implements Callable<String> {
        public String call() { return "ok"; }
    }
    public static void main(String[] args) {
        Sub<IllegalStateException> s = new Sub<>();
        Holder<Exception, String> h = new Holder<>(s);
        Holder<Exception, String> h2 = new Holder<>(Collections.singletonList(s));
        System.out.println(h.kind + ":" + h2.kind);
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn enum_array_initializer_and_try_with_resources_lambdas() {
    check_compile_and_run(
        "EnumAndTryResources",
        r#"
import java.io.Closeable;
public class EnumAndTryResources {
    enum Fs {
        WIN(new int[] { 0, '/' }, "\\"),
        UNIX(new int[] { 0 }, "/");
        final int[] illegal;
        final String sep;
        Fs(int[] illegal, String sep) { this.illegal = illegal; this.sep = sep; }
    }
    public static void main(String[] args) throws Exception {
        StringBuilder sb = new StringBuilder();
        try (Closeable c = () -> sb.append("closed")) {
            sb.append(Fs.WIN.illegal.length).append(Fs.UNIX.sep);
        }
        System.out.println(sb.toString());
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn try_with_resources_rejects_mutated_captured_local() {
    check_compile_and_run(
        "TryResourceNonFinalCapture",
        r#"
import java.io.Closeable;
public class TryResourceNonFinalCapture {
    public static void main(String[] args) throws Exception {
        int x = 1;
        try (Closeable c = () -> System.out.println(x)) {
            x = 2;
        }
    }
}
"#,
        false,
        false,
        &[8, 21],
    );
}

#[test]
fn fbounded_typevar_assignability_and_poly_method_reference_uncheck() {
    check_compile_and_run(
        "FboundedAndUncheck",
        r#"
import java.util.function.*;
public class FboundedAndUncheck {
    interface IOFn<T, R> { R apply(T t); }
    interface IOCons<T> { void accept(T t); }
    interface Base<T, B extends Base<T, B>> {
        B self();
        B onClose(Runnable r);
        String tag();
    }
    interface IOBase<T, S extends IOBase<T, S, B>, B extends Base<T, B>> {
        B unwrap();
        S wrap(B delegate);
        S onCloseIO(IORun r);
        default S passThrough() { return wrap(unwrap().self()); }
    }
    interface IORun { void run(); }
    static <T, R> R applyUncheck(IOFn<T, R> fn, T t) { return fn.apply(t); }
    static <T> void acceptUncheck(IOCons<T> c, T t) { c.accept(t); }
    static <T, S extends IOBase<T, S, B>, B extends Base<T, B>> B viaUncheck(S delegate, Runnable r, IOCons<Consumer<T>> sink) {
        acceptUncheck(sink, x -> {});
        return applyUncheck(delegate::onCloseIO, () -> r.run()).unwrap();
    }
    static final class Impl implements Base<String, Impl>, IOBase<String, ImplIO, Impl> {
        public Impl self() { return this; }
        public Impl onClose(Runnable r) { r.run(); return this; }
        public String tag() { return "impl"; }
        public Impl unwrap() { return this; }
        public ImplIO wrap(Impl d) { return new ImplIO(d); }
        public ImplIO onCloseIO(IORun r) { r.run(); return wrap(this); }
    }
    static final class ImplIO implements IOBase<String, ImplIO, Impl> {
        final Impl d;
        ImplIO(Impl d) { this.d = d; }
        public Impl unwrap() { return d; }
        public ImplIO wrap(Impl d) { return new ImplIO(d); }
        public ImplIO onCloseIO(IORun r) { r.run(); return this; }
    }
    public static void main(String[] args) {
        ImplIO io = new Impl().wrap(new Impl());
        Impl res = viaUncheck(io, () -> System.out.print("run:"), c -> c.accept("ok"));
        System.out.println(io.passThrough().unwrap().tag() + ":" + res.tag());
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn wildcard_super_capture_lub_and_explicit_varargs_and_poly_arg() {
    check_compile_and_run(
        "CaptureLubVarargsPoly",
        r#"
import java.util.*;
import java.util.function.*;
import java.util.stream.Stream;
public class CaptureLubVarargsPoly {
    interface IOBi<T, U> { void accept(T t, U u); }
    static <T, U> void eraseAccept(IOBi<T, U> c, T t, U u) { c.accept(t, u); }
    static <T, R> R collectLike(Stream<T> s, Supplier<R> sup, IOBi<R, ? super T> acc, BiConsumer<R, R> comb) {
        return s.collect(sup, (t, u) -> eraseAccept(acc, t, u), comb);
    }
    @SuppressWarnings("unchecked")
    static <T> T argZero(Object[] args) { return (T) args[0]; }
    static String acceptPath(String s, byte[] data) { return s + ":" + data.length; }
    public static void main(String[] args) {
        List<String> out = collectLike(Stream.of("a", "b"), ArrayList::new, List::add, List::addAll);
        long count = Stream.<Supplier<String>>of(() -> "x", () -> "y", () -> "z")
            .flatMap(sup -> Stream.of(sup.get())).count();
        String msg = acceptPath(argZero(new Object[] { "hi" }), new byte[3]);
        System.out.println(out + ":" + count + ":" + msg);
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn conditional_numeric_narrowing_jls_15_25_2() {
    check_compile_and_run(
        "ConditionalNarrowOk",
        r#"
public class ConditionalNarrowOk {
    static final int EOF = -1;
    public static void main(String[] args) {
        byte[] data = { 65, 66 };
        for (int i = 0; i < 3; i++) {
            final byte b = i < data.length ? data[i] : EOF;
            System.out.print(b + ",");
        }
        System.out.println();
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
    check_compile_and_run(
        "ConditionalNarrowTwoIntsFail",
        r#"
public class ConditionalNarrowTwoIntsFail {
    void f(boolean cond) {
        byte b = cond ? 1 : 2;
    }
}
"#,
        false,
        false,
        &[8, 21],
    );
    check_compile_and_run(
        "ConditionalNarrowCharFail",
        r#"
public class ConditionalNarrowCharFail {
    void f(boolean cond, byte by) {
        byte b = cond ? (char) 65 : by;
    }
}
"#,
        false,
        false,
        &[8, 21],
    );
    check_compile_and_run(
        "ConditionalNarrowOutOfRangeFail",
        r#"
public class ConditionalNarrowOutOfRangeFail {
    void f(boolean cond, byte by) {
        byte b = cond ? by : 300;
    }
}
"#,
        false,
        false,
        &[8, 21],
    );
}

#[test]
fn generic_call_casts_to_target_erasure_not_inferred_subtype() {
    check_compile_and_run(
        "GenericTargetCast",
        r#"
import java.lang.reflect.*;
public class GenericTargetCast {
    interface Iface { String ping(); }
    static class Concrete implements Iface { public String ping() { return "ok"; } }
    static <T extends Iface> T wrap(T in) {
        return (T) Proxy.newProxyInstance(
            Iface.class.getClassLoader(),
            new Class<?>[] { Iface.class },
            (p, m, a) -> m.invoke(in, a));
    }
    @SuppressWarnings({"unchecked", "rawtypes"})
    static Throwable rawNew(Class clazz) throws Exception {
        Class<Exception> typed = (Class<Exception>) clazz;
        Throwable t = typed.newInstance();
        return t;
    }
    public static void main(String[] args) throws Exception {
        Concrete c = new Concrete();
        Iface shielded = wrap(c);
        Throwable err = rawNew(Error.class);
        System.out.println(shielded.ping() + ":" + err.getClass().getName());
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn class_header_shadowing_wildcard_lub_and_cast_diamond() {
    check_compile_and_run(
        "ClassHeaderShadowAndLubAndCastDiamond",
        r#"
import java.lang.annotation.*;
import java.util.*;
import java.util.stream.*;

abstract class BaseVfs {}

public class ClassHeaderShadowAndLubAndCastDiamond extends BaseVfs {
    static class BaseVfs {
        static Class<?> BaseVfs;
    }

    @interface A1 {}
    @interface A2 {}
    @interface A3 {}

    private static final Set<Class<? extends Annotation>> ANNOS =
        Stream.of(A1.class, A2.class, A3.class).collect(Collectors.toSet());

    static class Adapter<T> {}
    static class DateHolder<T extends Date> extends Adapter<T> {
        final Class<T> cls;
        DateHolder(Class<T> cls) { this.cls = cls; }
    }

    @SuppressWarnings("unchecked")
    static <T> Adapter<T> castDiamond(boolean ok) {
        return ok ? (Adapter<T>) new DateHolder<>(Date.class) : null;
    }

    static class Spec {
        String tag;
    }

    static String secure(java.util.function.Consumer<? super Spec> customizer) {
        Spec s = new Spec();
        customizer.accept(s);
        return s.tag;
    }

    static String secure(String unused) {
        return unused;
    }

    void applySpec(Spec s) {
        s.tag = "tls";
    }

    public static void main(String[] args) {
        BaseVfs.BaseVfs = String.class;
        Adapter<String> a = castDiamond(true);
        String tls = secure(new ClassHeaderShadowAndLubAndCastDiamond()::applySpec);
        System.out.println(BaseVfs.BaseVfs.getSimpleName() + ":" + ANNOS.size() + ":" + (a != null) + ":" + tls);
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn assertj_bytecode_field_cast_bridge_dedup_array_erasure_and_varargs_ternary() {
    check_compile_and_run(
        "AssertjBytecodeRegressions",
        r#"
import java.util.*;

abstract class BaseHolder<T> {
    protected T actual;
    BaseHolder(T actual) { this.actual = actual; }
}

class StringHolder extends BaseHolder<String> {
    StringHolder(String s) { super(s); }
    int len() { return actual.length(); }
}

class PackageBase<SELF extends PackageBase<SELF>> {
    @SuppressWarnings("unchecked")
    public SELF self() { return (SELF) this; }
}

abstract class ArrayBase<SELF extends ArrayBase<SELF, E>, E> {
    final E[] items;
    ArrayBase(E[] items) { this.items = items; }
    abstract SELF newArray(E[] items);
    SELF copy() { return newArray(items); }
}

class ConcreteArray<E> extends ArrayBase<ConcreteArray<E>, E> {
    ConcreteArray(E[] items) { super(items); }
    @Override
    ConcreteArray<E> newArray(E[] items) { return new ConcreteArray<>(items); }
}

public class AssertjBytecodeRegressions extends PackageBase<AssertjBytecodeRegressions> {
    @Override
    public AssertjBytecodeRegressions self() { return this; }

    @SafeVarargs
    static <T> T[] array(T... values) { return values; }

    static Class<?>[] permitted(boolean present, Class<?>[] existing) {
        return present ? existing : array();
    }

    public static void main(String[] args) {
        StringHolder h = new StringHolder("assertj");
        AssertjBytecodeRegressions p = new AssertjBytecodeRegressions().self();
        ArrayBase<?, String> ab = new ConcreteArray<>(new String[] { "a", "b" });
        ArrayBase<?, ?> copied = ab.copy();
        Class<?>[] empty = permitted(false, new Class<?>[] { String.class });
        System.out.println(
            h.len() + ":" + (p != null) + ":" + copied.items.length + ":" + empty.getClass().getComponentType().getSimpleName() + ":" + empty.length
        );
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn spring_null_array_local_and_implicit_lambda_ternary() {
    check_compile_and_run(
        "SpringBytecodeRegressions",
        r#"
import java.util.function.*;

public class SpringBytecodeRegressions {
    static String readMaybeNullArray(boolean flag) {
        String[] arr = null;
        if (flag) {
            arr = new String[] { "ok" };
        }
        return arr != null ? arr[0] : "none";
    }

    static <T, R> R applyFn(T input, Function<T, R> fn) {
        return fn.apply(input);
    }

    public static void main(String[] args) {
        String r1 = readMaybeNullArray(true);
        String r2 = readMaybeNullArray(false);
        CharSequence r3 = applyFn(true, b -> b ? "yes" : new StringBuilder("no"));
        System.out.println(r1 + ":" + r2 + ":" + r3);
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn guava_inference_inner_enclosing_diamond_and_nested_anon_captures() {
    check_compile_and_run(
        "GuavaInferenceRegressions",
        r#"
import java.lang.reflect.Type;
import java.util.*;
import java.util.Map.Entry;
import java.util.function.*;

public class GuavaInferenceRegressions<K extends Comparable<K>, V> {
    interface Pred<T> extends Predicate<T> {
        boolean apply(T t);
        @Override default boolean test(T t) { return apply(t); }
    }
    interface Func<F, T> extends Function<F, T> {
        @Override T apply(F f);
    }

    static <T> Pred<T> in(Collection<? extends T> c) { return c::contains; }
    static <T> Pred<T> not(Pred<T> p) { return t -> !p.apply(t); }
    static <T> Pred<T> equalTo(T target) { return t -> Objects.equals(t, target); }
    static <T> Pred<T> instanceOf(Class<?> clazz) { return clazz::isInstance; }
    static <A, B> Pred<A> compose(Pred<B> p, Func<A, ? extends B> f) {
        return a -> p.apply(f.apply(a));
    }
    static <T> List<T> filter(Iterable<T> src, Pred<? super T> p) {
        List<T> out = new ArrayList<>();
        for (T t : src) if (p.apply(t)) out.add(t);
        return out;
    }

    static class BaseTable<R, C, Val> {
        class Row {
            Val stored;
            Val put(C c, Val v) { Val old = stored; stored = v; return old; }
        }
    }
    static class TreeTable<R, C, Val> extends BaseTable<R, C, Val> {
        class TreeRow extends Row {
            @Override
            Val put(C c, Val v) { return super.put(c, v); }
        }
    }

    static class Builder<K0, V0> {
        static class Cache<K1, V1> {
            final Function<? super K1, V1> loader;
            Cache(Builder<? super K1, ? super V1> b, Function<? super K1, V1> loader) {
                this.loader = loader;
            }
        }
        <K1 extends K0, V1 extends V0> Cache<K1, V1> build(Function<? super K1, V1> loader) {
            return new Cache<>(this, loader);
        }
    }

    class Sub {
        class AsMap {
            private boolean removeEntryIf(Pred<? super Entry<List<K>, V>> p) {
                Entry<List<K>, V> entry = new AbstractMap.SimpleEntry<>(Collections.emptyList(), null);
                return p.apply(entry);
            }
            boolean runKeySet(Collection<?> c) {
                Set<List<K>> ks = new AbstractSet<List<K>>() {
                    @Override public Iterator<List<K>> iterator() { return Collections.emptyIterator(); }
                    @Override public int size() { return 0; }
                    @Override public boolean retainAll(Collection<?> col) {
                        return removeEntryIf(compose(not(in(col)), Entry::getKey));
                    }
                };
                return ks.retainAll(c);
            }
        }
    }

    static String nestedAnonCapture(final String outerVal) {
        return new Object() {
            String go() {
                return new Object() {
                    String leaf() { return outerVal + "!"; }
                }.leaf();
            }
        }.go();
    }

    public static void main(String[] args) {
        GuavaInferenceRegressions<String, Integer> g = new GuavaInferenceRegressions<>();
        boolean rem = g.new Sub().new AsMap().runKeySet(Collections.singletonList("x"));

        TreeTable<String, String, Integer> tt = new TreeTable<>();
        TreeTable<String, String, Integer>.TreeRow row = tt.new TreeRow();
        row.put("k", 42);
        Integer prev = row.put("k", 99);

        Builder<Object, Object> b = new Builder<>();
        Builder.Cache<String, Integer> cache = b.build((CharSequence cs) -> cs.length());

        List<Type> bounds = Arrays.<Type>asList(Object.class, String.class);
        List<Type> filteredBounds = filter(bounds, not(equalTo(Object.class)));
        List<Object> objs = Arrays.<Object>asList("a", 1, "b");
        List<Object> nonStrings = filter(objs, not(instanceOf(String.class)));

        System.out.println(
            rem + ":" + prev + ":" + cache.loader.apply("abc") + ":"
                + filteredBounds.size() + ":" + nonStrings.size() + ":" + nestedAnonCapture("hi")
        );
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}

#[test]
fn jsr308_type_param_bounds_varargs_and_qualified_param_annotations() {
    check_compile_and_run(
        "Jsr308TypeUseParity",
        r#"
import java.lang.annotation.*;
import java.lang.reflect.*;
import java.util.*;

@Retention(RetentionPolicy.RUNTIME)
@Target(ElementType.TYPE_USE)
@interface Nullable {}

public class Jsr308TypeUseParity<E extends @Nullable Object, C extends @Nullable Comparable<C>> {
    static <T extends @Nullable Object> @Nullable T genericBound(T value) {
        return value;
    }

    static <T extends @Nullable Comparable<T>> T ifaceBound(T value) {
        return value;
    }

    static void varargs(@Nullable Object @Nullable ... items) {}

    static void qualified(java.util.@Nullable Optional<String> opt, java.util.Map.@Nullable Entry<String, @Nullable Integer> entry) {}

    static String describe(AnnotatedType t) {
        StringBuilder sb = new StringBuilder();
        sb.append(t.isAnnotationPresent(Nullable.class));
        if (t instanceof AnnotatedArrayType) {
            sb.append("[comp=").append(describe(((AnnotatedArrayType) t).getAnnotatedGenericComponentType())).append("]");
        } else if (t instanceof AnnotatedParameterizedType) {
            sb.append("<");
            AnnotatedType[] args = ((AnnotatedParameterizedType) t).getAnnotatedActualTypeArguments();
            for (int i = 0; i < args.length; i++) {
                if (i > 0) sb.append(",");
                sb.append(describe(args[i]));
            }
            sb.append(">");
        }
        return sb.toString();
    }

    public static void main(String[] args) throws Exception {
        TypeVariable<?>[] ctps = Jsr308TypeUseParity.class.getTypeParameters();
        System.out.println("classE=" + describe(ctps[0].getAnnotatedBounds()[0]));
        System.out.println("classC=" + describe(ctps[1].getAnnotatedBounds()[0]));

        Method m1 = Jsr308TypeUseParity.class.getDeclaredMethod("genericBound", Object.class);
        System.out.println("m1Bound=" + describe(m1.getTypeParameters()[0].getAnnotatedBounds()[0]));
        System.out.println("m1Ret=" + describe(m1.getAnnotatedReturnType()));

        Method m2 = Jsr308TypeUseParity.class.getDeclaredMethod("ifaceBound", Comparable.class);
        System.out.println("m2Bound=" + describe(m2.getTypeParameters()[0].getAnnotatedBounds()[0]));

        Method m3 = Jsr308TypeUseParity.class.getDeclaredMethod("varargs", Object[].class);
        System.out.println("m3Varargs=" + describe(m3.getAnnotatedParameterTypes()[0]));

        Method m4 = Jsr308TypeUseParity.class.getDeclaredMethod("qualified", Optional.class, Map.Entry.class);
        System.out.println("m4Opt=" + describe(m4.getAnnotatedParameterTypes()[0]));
        System.out.println("m4Entry=" + describe(m4.getAnnotatedParameterTypes()[1]));
    }
}
"#,
        true,
        true,
        &[8, 21],
    );
}
