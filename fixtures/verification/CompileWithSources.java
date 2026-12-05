import com.sun.source.util.JavacTask;
import com.sun.source.util.TaskEvent;
import com.sun.source.util.TaskListener;
import java.net.URI;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;
import javax.tools.JavaCompiler;
import javax.tools.ForwardingJavaFileManager;
import javax.tools.JavaFileManager;
import javax.tools.JavaFileObject;
import javax.tools.StandardJavaFileManager;
import javax.tools.StandardLocation;
import javax.tools.ToolProvider;

/** Run the reference compiler, recording only the source files it actually parses. */
public final class CompileWithSources {
    public static void main(String[] args) {
        try {
            System.exit(compile(args));
        } catch (Throwable failure) {
            failure.printStackTrace();
            System.exit(2); // Harness/compiler failure is not a normal source rejection.
        }
    }

    private static int compile(String[] args) throws Exception {
        if (args.length != 3 && args.length != 4) throw new IllegalArgumentException("sources options selected-sources [source-packages]");
        final List<String> sources = Files.readAllLines(Paths.get(args[0]), StandardCharsets.UTF_8);
        final List<String> options = Files.readAllLines(Paths.get(args[1]), StandardCharsets.UTF_8);
        final Set<String> selected = new LinkedHashSet<String>();
        final Set<String> sourcePackages = new LinkedHashSet<String>();
        for (String source : sources) selected.add(Paths.get(source).toAbsolutePath().normalize().toString());
        final JavaCompiler compiler = ToolProvider.getSystemJavaCompiler();
        if (compiler == null) throw new IllegalStateException("A complete JDK is required");
        final boolean success;
        try (StandardJavaFileManager files = compiler.getStandardFileManager(null, null, StandardCharsets.UTF_8)) {
            Iterable<? extends JavaFileObject> units = files.getJavaFileObjectsFromStrings(sources);
            JavaFileManager packageListing = new ForwardingJavaFileManager<StandardJavaFileManager>(files) {
                @Override public Iterable<JavaFileObject> list(Location location, String packageName,
                        Set<JavaFileObject.Kind> kinds, boolean recurse) throws IOException {
                    List<JavaFileObject> entries = new ArrayList<JavaFileObject>();
                    for (JavaFileObject file : super.list(location, packageName, kinds, recurse)) {
                        entries.add(file);
                        if (location == StandardLocation.SOURCE_PATH && file.getKind() == JavaFileObject.Kind.SOURCE) {
                            String binary = super.inferBinaryName(location, file);
                            int dot = binary == null ? -1 : binary.lastIndexOf('.');
                            if (dot > 0) sourcePackages.add(binary.substring(0, dot));
                        }
                    }
                    return entries;
                }
            };
            JavacTask task = (JavacTask) compiler.getTask(null, packageListing, null, options, null, units);
            task.addTaskListener(new TaskListener() {
                @Override public void started(TaskEvent event) { }
                @Override public void finished(TaskEvent event) {
                    if (event.getKind() != TaskEvent.Kind.PARSE || event.getCompilationUnit() == null) return;
                    URI uri = event.getCompilationUnit().getSourceFile().toUri();
                    if (!"file".equalsIgnoreCase(uri.getScheme())) {
                        throw new IllegalStateException("Unexpected non-file source: " + uri);
                    }
                    selected.add(Paths.get(uri).toAbsolutePath().normalize().toString());
                }
            });
            success = task.call();
        } finally {
            Path destination = Paths.get(args[2]);
            Files.write(destination, new ArrayList<String>(selected), StandardCharsets.UTF_8);
            if (args.length == 4) Files.write(Paths.get(args[3]), new ArrayList<String>(sourcePackages), StandardCharsets.UTF_8);
        }
        return success ? 0 : 1;
    }
}
