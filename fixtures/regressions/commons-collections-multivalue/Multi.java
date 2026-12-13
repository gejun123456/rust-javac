import java.util.ArrayList;
import java.util.Collection;
import java.util.HashMap;
import java.util.Map;

// Reduced from the two overloads and the nested factory in MultiValueMap.
public class Multi<K, V> {
    interface Supplier<T> { T get(); }

    static class Maker<T> implements Supplier<T> {
        final Class<T> type;
        Maker(Class<T> type) { this.type = type; }
        public T get() { return null; }
    }

    final Supplier<? extends Collection<V>> maker;

    <C extends Collection<V>> Multi(Map<K, ? super C> map, Supplier<C> src) {
        this.maker = src;
    }

    static <K, V, C extends Collection<V>> Multi<K, V> make(Map<K, ? super C> map, Class<C> type) {
        return new Multi<>(map, new Maker<>(type));
    }

    static <K, V, C extends Collection<V>> Multi<K, V> make(
            Map<K, ? super C> map, java.util.function.Supplier<C> type) {
        throw new AssertionError();
    }

    @SuppressWarnings({"unchecked", "rawtypes"})
    static <K, V> Multi<K, V> test(Map<K, ? super Collection<V>> map) {
        return Multi.<K, V, ArrayList>make((Map<K, ? super Collection>) map, ArrayList.class);
    }

    public static void main(String[] args) {
        System.out.println(Multi.<String, Integer>test(new HashMap<String, Object>()) != null);
    }
}
