import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.HashSet;
import java.util.Map;
import java.util.Optional;
import java.util.Set;
import org.openjdk.asmtools.common.Environment;
import org.openjdk.asmtools.common.outputs.ByteOutput;

/** Runs the locked assembler in memory, retaining intentionally malformed bytes. */
public class AssembleFixture {
    private static class Output extends ByteOutput {
        final Map<String, String> names = new HashMap<>();
        @Override public void startClass(String name, Optional<String> suffix, Environment environment)
                throws java.io.IOException {
            if (names.putIfAbsent(name, name + suffix.orElse("")) != null)
                throw new java.io.IOException("duplicate assembly output: " + name);
            super.startClass(name, suffix, environment);
        }
    }

    public static void main(String[] args) throws Exception {
        if (args.length != 3) throw new IllegalArgumentException("mode output-directory source");
        Output output = new Output();
        int status;
        if (args[0].equals("jcoder")) status = new org.openjdk.asmtools.jcoder.Main(output, args[2]).compile();
        else if (args[0].equals("jasm")) status = new org.openjdk.asmtools.jasm.Main(output, args[2]).compile();
        else throw new IllegalArgumentException("unknown assembler: " + args[0]);
        if (status != 0) System.exit(status);
        Path root = Path.of(args[1]).toAbsolutePath().normalize();
        Set<Path> paths = new HashSet<>();
        // Validate the complete batch before writing any author-controlled name.
        for (var item : output.getOutputs()) {
            String name = output.names.get(item.getFqn());
            Path path = root.resolve(name).normalize();
            if (!path.startsWith(root) || path.equals(root) || name.contains("\\")
                    || !name.endsWith(".class") || !paths.add(path))
                throw new IllegalArgumentException("invalid assembly class path: " + name);
        }
        if (paths.isEmpty()) throw new IllegalArgumentException("assembly produced no class files");
        for (var item : output.getOutputs()) {
            Path path = root.resolve(output.names.get(item.getFqn())).normalize();
            Files.createDirectories(path.getParent());
            Files.write(path, item.getBody());
        }
    }
}
