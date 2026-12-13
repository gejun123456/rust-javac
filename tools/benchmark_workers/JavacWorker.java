import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.security.*;
import java.util.*;
import java.util.regex.Pattern;
import javax.tools.*;

/** Benchmark-only javac API worker speaking the Rust client's v1 protocol.
 * Each task gets a new compilation context. File managers are reused per
 * language/platform profile; the benchmark pins immutable binary dependencies.
 */
public final class JavacWorker {
    private static final int MAX_FRAME = 16 * 1024 * 1024;
    private final JavaCompiler compiler = ToolProvider.getSystemJavaCompiler();
    private final Map<String, StandardJavaFileManager> managers = new HashMap<>();
    private final boolean freshFileManager;

    private JavacWorker(boolean freshFileManager) { this.freshFileManager = freshFileManager; }

    private static String string(DataInputStream in) throws IOException {
        int length = in.readInt();
        if (length < 0 || length > MAX_FRAME) throw new IOException("invalid string length");
        byte[] value = in.readNBytes(length);
        if (value.length != length) throw new EOFException();
        return new String(value, StandardCharsets.UTF_8);
    }
    private static List<String> strings(DataInputStream in) throws IOException {
        int count = in.readInt();
        if (count < 0 || count > MAX_FRAME / 4) throw new IOException("invalid string count");
        List<String> values = new ArrayList<>();
        for (int i = 0; i < count; i++) values.add(string(in));
        return values;
    }
    private static void string(DataOutputStream out, String value) throws IOException {
        byte[] bytes = value.getBytes(StandardCharsets.UTF_8);
        out.writeInt(bytes.length);
        out.write(bytes);
    }
    private static Path absolute(Path cwd, String path) {
        return cwd.resolve(path).normalize().toAbsolutePath();
    }
    private boolean request(DataInputStream in, DataOutputStream out, String secret) throws Exception {
        if (!string(in).equals("rust-javac-worker-v1")) throw new IOException("protocol mismatch");
        if (!MessageDigest.isEqual(string(in).getBytes(StandardCharsets.UTF_8), secret.getBytes(StandardCharsets.UTF_8))) {
            throw new IOException("authentication failed");
        }
        int operation = in.readInt();
        if (operation == 0) { out.writeInt(0); out.writeInt(0); return true; }
        if (operation != 1) throw new IOException("invalid operation");
        string(in); // Client JAVA_HOME: both benchmark workers use the pinned JDK.
        Path cwd = Path.of(string(in));
        int release = in.readInt();
        boolean hostPlatform = in.readInt() != 0;
        String output = string(in);
        List<String> classpath = strings(in);
        List<String> sources = strings(in);
        strings(in); // Source packages are irrelevant to these explicit inputs.
        in.readInt(); // No incremental output reuse.
        boolean debug = in.readInt() != 0;
        boolean parameters = in.readInt() != 0;
        if (in.available() != 0) throw new IOException("trailing request bytes");
        List<String> options = new ArrayList<>();
        if (hostPlatform) options.addAll(List.of("-source", "" + release, "-target", "" + release));
        else options.addAll(List.of("--release", "" + release));
        options.addAll(List.of("-encoding", "UTF-8", "-proc:none", "-implicit:none", "-sourcepath", "",
            "-d", absolute(cwd, output).toString(), debug ? "-g" : "-g:source,lines"));
        if (parameters) options.add("-parameters");
        List<String> paths = new ArrayList<>();
        for (String entry : classpath) {
            for (String path : entry.split(Pattern.quote(File.pathSeparator))) {
                if (!path.isEmpty()) paths.add(absolute(cwd, path).toString());
            }
        }
        options.addAll(List.of("-classpath", paths.isEmpty() ? cwd.toString() : String.join(File.pathSeparator, paths)));
        String profile = release + ":" + hostPlatform;
        StandardJavaFileManager manager = freshFileManager
            ? compiler.getStandardFileManager(null, Locale.ROOT, StandardCharsets.UTF_8)
            : managers.computeIfAbsent(profile,
                ignored -> compiler.getStandardFileManager(null, Locale.ROOT, StandardCharsets.UTF_8));
        List<Path> inputs = sources.stream().map(path -> absolute(cwd, path)).toList();
        StringWriter diagnostics = new StringWriter();
        boolean success;
        try {
            success = compiler.getTask(diagnostics, manager, null, options, null,
                manager.getJavaFileObjectsFromPaths(inputs)).call();
        } finally {
            if (freshFileManager) manager.close();
        }
        out.writeInt(success ? 0 : 1);
        out.writeInt(success ? 0 : 1);
        if (!success) string(out, diagnostics.toString());
        return false;
    }
    private void run() throws Exception {
        if (compiler == null) throw new IllegalStateException("a full JDK is required");
        byte[] random = new byte[32];
        new SecureRandom().nextBytes(random);
        String secret = HexFormat.of().formatHex(random);
        try (ServerSocket server = new ServerSocket(0, 50, InetAddress.getByName("127.0.0.1"))) {
            System.out.println("RUST_JAVAC_WORKER=127.0.0.1:" + server.getLocalPort() + "/" + secret);
            System.out.flush();
            boolean stop = false;
            while (!stop) {
                try (Socket socket = server.accept()) {
                    socket.setTcpNoDelay(true);
                    socket.setSoTimeout(10000);
                    DataInputStream network = new DataInputStream(socket.getInputStream());
                    int size = network.readInt();
                    if (size < 0 || size > MAX_FRAME) throw new IOException("invalid frame size");
                    byte[] frame = network.readNBytes(size);
                    if (frame.length != size) throw new EOFException();
                    ByteArrayOutputStream bytes = new ByteArrayOutputStream();
                    DataOutputStream response = new DataOutputStream(bytes);
                    try {
                        stop = request(new DataInputStream(new ByteArrayInputStream(frame)), response, secret);
                    } catch (Exception error) {
                        bytes.reset(); response.writeInt(2); response.writeInt(1); string(response, error.toString());
                    }
                    DataOutputStream target = new DataOutputStream(socket.getOutputStream());
                    target.writeInt(bytes.size()); bytes.writeTo(target); target.flush();
                }
            }
        } finally {
            for (StandardJavaFileManager manager : managers.values()) manager.close();
        }
    }
    public static void main(String[] args) throws Exception {
        new JavacWorker(Arrays.asList(args).contains("--fresh-file-manager")).run();
    }
}
