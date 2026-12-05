import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.util.List;

public class VerifyClasses {
    public static void main(String[] args) throws Exception {
        List<String> names = Files.readAllLines(Paths.get(args[0]), StandardCharsets.UTF_8);
        int passed = 0;
        int failed = 0;
        for (String name : names) {
            try {
                Class<?> type = Class.forName(name, false, VerifyClasses.class.getClassLoader());
                type.getDeclaredConstructors();
                type.getDeclaredMethods();
                type.getDeclaredFields();
                passed++;
            } catch (Throwable error) {
                failed++;
                System.out.println("VERIFY_ERROR\t" + name + "\t" + error);
                error.printStackTrace(System.out);
            }
        }
        System.out.println("VERIFY_SUMMARY\tclasses=" + names.size() + "\tpassed=" + passed + "\tfailed=" + failed);
        if (failed != 0) System.exit(1);
    }
}
