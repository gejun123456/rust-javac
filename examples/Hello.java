import java.util.function.Supplier;

public class Hello {
    public static void main(String[] args) {
        Supplier<String> greeting = () -> "hello rust-javac";
        System.out.println(greeting.get());
    }
}
