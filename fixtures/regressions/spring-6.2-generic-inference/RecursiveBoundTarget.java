import java.util.ArrayList;
import java.util.List;

public class RecursiveBoundTarget {
    interface Condition<T> { T combine(T other); }
    static class Value implements Condition<Value> {
        final int number;
        Value(int number) { this.number = number; }
        public Value combine(Value other) { return new Value(number + other.number); }
    }
    @SuppressWarnings("unchecked")
    static <T extends Condition<T>> T combine(Condition<?> first, Condition<?> second) {
        return ((T) first).combine((T) second);
    }
    public static void main(String[] args) {
        Condition<?> first = new Value(20);
        Condition<?> second = new Value(22);
        List<Condition<?>> result = new ArrayList<>();
        result.add(combine(first, second));
        System.out.println(((Value) result.get(0)).number);
    }
}
