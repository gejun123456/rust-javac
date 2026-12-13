import java.nio.file.*;
import java.util.*;

/** Verifies a coherent set of freshly built Spring JARs, outside benchmark timing. */
public final class GradleJarVerifier {
    public static void main(String[] args) throws Exception {
        int count = 0;
        for (String line : Files.readAllLines(Paths.get(args[0]))) {
            String[] parts = line.split("\t", 2);
            Path expected = Paths.get(parts[0]).toRealPath();
            Class<?> type = Class.forName(parts[1], false, GradleJarVerifier.class.getClassLoader());
            Path actual = Paths.get(type.getProtectionDomain().getCodeSource().getLocation().toURI()).toRealPath();
            if (!actual.equals(expected)) throw new AssertionError("Foreign class: " + parts[1]);
            type.getDeclaredFields();
            type.getDeclaredMethods();
            type.getDeclaredConstructors();
            count++;
        }
        if (count == 0) throw new AssertionError("No classes checked");
        for (String project : Arrays.asList("spring-jcl", "spring-core", "spring-beans", "spring-aop", "spring-expression", "spring-context")) {
            OssWorkerVerifier.smoke(project);
        }
        System.out.println("VERIFIED_JAR_CLASSES=" + count + " ORIGINS_OK=true SIX_SMOKES_OK=true");
    }
}
