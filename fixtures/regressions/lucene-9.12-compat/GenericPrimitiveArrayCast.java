import java.util.ArrayList;
import java.util.List;

public class GenericPrimitiveArrayCast {
    @SuppressWarnings("unchecked")
    static List<byte[]> cast(Object value) {
        return (List<byte[]>) value;
    }

    public static void main(String[] args) {
        List<byte[]> values = new ArrayList<>();
        values.add(new byte[] {7});
        System.out.println(cast(values).get(0)[0]);
    }
}
