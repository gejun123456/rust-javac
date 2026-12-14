// Compile once against Gradle 8.14.3's own libraries. See measure_edits.py.
import org.gradle.api.JavaVersion
import org.gradle.api.Plugin
import org.gradle.api.Project
import org.gradle.api.file.FileTree
import org.gradle.api.tasks.compile.JavaCompile
import java.util.concurrent.ThreadFactory
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import groovy.transform.CompileStatic
import java.nio.ByteBuffer
import java.nio.charset.StandardCharsets
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.util.concurrent.Callable
import java.util.concurrent.Executors
import org.gradle.api.internal.TaskOutputsInternal
import org.gradle.api.internal.cache.StringInterner
import org.gradle.api.internal.provider.PropertyFactory
import org.gradle.api.internal.tasks.compile.CleaningJavaCompiler
import org.gradle.api.internal.tasks.compile.CommandLineJavaCompileSpec
import org.gradle.api.internal.tasks.compile.CompilationFailedException
import org.gradle.api.internal.tasks.compile.JavaCompileExecutableUtils
import org.gradle.api.internal.tasks.compile.JavaCompileSpec
import org.gradle.api.internal.tasks.compile.incremental.IncrementalCompilerFactory
import org.gradle.api.internal.tasks.compile.incremental.classpath.ClassSetAnalyzer
import org.gradle.api.internal.tasks.compile.incremental.recomp.RecompilationSpecProvider
import org.gradle.api.tasks.WorkResult
import org.gradle.api.tasks.WorkResults
import org.gradle.internal.file.Deleter
import org.gradle.internal.operations.BuildOperationExecutor
import org.gradle.internal.service.ServiceRegistry
import org.gradle.jvm.toolchain.internal.DefaultToolchainJavaCompiler
import org.gradle.jvm.toolchain.internal.JavaCompilerFactory
import org.gradle.jvm.toolchain.internal.JavaToolchain
import org.gradle.language.base.internal.compile.CompileSpec
import org.gradle.language.base.internal.compile.Compiler
import org.gradle.language.base.internal.tasks.StaleOutputCleaner

// The v1 worker accepts a resolved CompilerConfig, not arbitrary javac options.
// Keep this allowlist narrow. The executable handles everything else.
@CompileStatic
class RustWorker {
    private static final int MAX_FRAME = 16 * 1024 * 1024

    private static void string(DataOutputStream out, String value) {
        byte[] bytes = value.getBytes(StandardCharsets.UTF_8)
        out.writeInt(bytes.length)
        out.write(bytes)
    }

    private static void paths(DataOutputStream out, Collection<File> files) {
        out.writeInt(files.size())
        for (File file : files) string(out, file.absolutePath)
    }

    private static void checkResponse(DataInputStream stream) {
        int size = stream.readInt()
        if (size < 8 || size > MAX_FRAME) throw new IOException('Invalid worker response size')
        byte[] frame = new byte[size]
        stream.readFully(frame)
        DataInputStream input = new DataInputStream(new ByteArrayInputStream(frame))
        int code = input.readInt()
        int count = input.readInt()
        if (code < 0 || code > 2 || count < 0 || count > (size - 8).intdiv(4)) {
            throw new IOException('Invalid worker response')
        }
        for (int i = 0; i < count; i++) {
            int length = input.readInt()
            if (length < 0 || length > input.available()) throw new IOException('Invalid diagnostic length')
            byte[] bytes = new byte[length]
            input.readFully(bytes)
            System.err.println(StandardCharsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(bytes)))
        }
        if (input.available() != 0) throw new IOException('Trailing worker response data')
        if (code != 0) throw new CompilationFailedException(code)
    }

    static WorkResult tryCompile(JavaCompileSpec spec) {
        String endpoint = System.getenv('RUST_JAVAC_WORKER')
        String home = System.getenv('JAVA_HOME')
        if (!endpoint || !home || !new File(home).absolute) return null
        def options = spec.compileOptions
        def fork = options.forkOptions
        if (!spec.release || spec.release < 8 || spec.release > 21 ||
                spec.classesToProcess || options.sourcepath || options.bootClasspath ||
                options.extensionDirs || options.headerOutputDirectory || options.javaModuleVersion ||
                options.javaModuleMainClass || options.deprecation || options.verbose ||
                options.listFiles || !options.warnings || !options.debug || options.debugOptions.debugLevel ||
                !'UTF-8'.equalsIgnoreCase(options.encoding) || fork.jvmArgs ||
                fork.memoryInitialSize || fork.memoryMaximumSize ||
                !options.compilerArgs.every { it == '-proc:none' || it == '-parameters' }) return null

        List<File> sources = spec.sourceFiles.toList()
        if (!sources || sources.any { File f -> !f.name.endsWith('.java') || f.name == 'module-info.java' } ||
                spec.compileClasspath.any { File f -> f.path.contains(File.pathSeparator) }) return null

        def match = endpoint =~ /^127\.0\.0\.1:([0-9]{1,5})\/([0-9a-f]{64})$/
        if (!match.matches()) throw new IOException('Invalid loopback worker endpoint')
        int port = Integer.parseInt(match.group(1))
        if (port < 1 || port > 65535) throw new IOException('Invalid worker port')
        // Match std::fs::canonicalize, including its Windows verbatim prefix.
        String jdk = new File(home).toPath().toRealPath().toString()
        if (File.separator == '\\') {
            jdk = jdk.startsWith('\\\\') ? '\\\\?\\UNC\\' + jdk.substring(2) : '\\\\?\\' + jdk
        }
        ByteArrayOutputStream buffer = new ByteArrayOutputStream()
        DataOutputStream out = new DataOutputStream(buffer)
        string(out, 'rust-javac-worker-v1')
        string(out, match.group(2))
        out.writeInt(1) // compile
        string(out, jdk)
        string(out, spec.workingDir.absolutePath)
        out.writeInt(spec.release)
        out.writeInt(0) // --release uses the target platform
        string(out, spec.destinationDir.absolutePath)
        paths(out, new LinkedHashSet<File>(spec.compileClasspath))
        paths(out, sources)
        out.writeInt(0) // source packages
        out.writeInt(0) // Gradle selects incremental inputs
        out.writeInt(1) // -g
        out.writeInt(options.compilerArgs.contains('-parameters') ? 1 : 0)
        if (buffer.size() > MAX_FRAME) return null

        // Gradle's normal compiler wrapper initializes this for its incremental
        // dependency analysis. This path requires explicit -proc:none.
        spec.setEffectiveAnnotationProcessors(Collections.emptySet())
        submit(endpoint, port, match.group(2), buffer, sources.size())
        return WorkResults.didWork(true)
    }

    // The worker serializes compiles. Keep one connection per plugin classloader.
    private static Socket socket
    private static String connectedEndpoint

    private static void disconnect() {
        Socket old = socket
        socket = null
        connectedEndpoint = null
        if (old != null) old.close()
    }

    private static void exchange(ByteArrayOutputStream buffer) {
        DataOutputStream request = new DataOutputStream(new BufferedOutputStream(socket.outputStream))
        request.writeInt(buffer.size())
        buffer.writeTo(request)
        request.flush()
        checkResponse(new DataInputStream(socket.inputStream))
    }

    private static synchronized void submit(String endpoint, int port, String token,
            ByteArrayOutputStream buffer, int count) {
        if (endpoint != connectedEndpoint) disconnect()
        try {
            if (socket != null) {
                // Only a side-effect-free probe can be retried. A lost reply to a
                // compile may mean the worker is still writing to its destination.
                ByteArrayOutputStream ping = new ByteArrayOutputStream()
                DataOutputStream out = new DataOutputStream(ping)
                string(out, 'rust-javac-worker-v1')
                string(out, token)
                out.writeInt(2)
                try {
                    exchange(ping)
                } catch (EOFException | SocketException stale) {
                    disconnect()
                }
            }
            boolean reused = socket != null
            if (!reused) {
                socket = new Socket()
                socket.connect(new InetSocketAddress('127.0.0.1', port), 3000)
                socket.soTimeout = 600000
                socket.tcpNoDelay = true
                connectedEndpoint = endpoint
            }
            System.out.println("rust-javac direct worker sources=" + count + " reused=" + reused)
            exchange(buffer)
        } catch (IOException failure) {
            disconnect()
            throw failure
        }
    }
}

@CompileStatic
class RustRetryCompiler extends DefaultToolchainJavaCompiler {
    RustRetryCompiler(JavaToolchain home, JavaCompilerFactory factory) {
        super(home, factory)
    }

    @Override
    <T extends CompileSpec> WorkResult execute(T input) {
        if (!(input instanceof CommandLineJavaCompileSpec) || !(input instanceof JavaCompileSpec)) {
            return super.execute(input)
        }
        JavaCompileSpec spec = (JavaCompileSpec) input
        File dest = spec.destinationDir
        // In an incremental transaction Gradle has already stashed the old
        // classes and put the remaining classes on the compilation classpath.
        if (!spec.compileOptions.compilerArgs.contains('-proc:none') ||
                spec.annotationProcessorPath || spec.modulePath ||
                new File(dest, 'module-info.class').exists()) {
            return super.execute(input)
        }
        boolean incremental = spec.classesToCompile && spec.compileClasspath.contains(dest)
        File stage = incremental ? Files.createTempDirectory(spec.tempDir.toPath(), 'rust-javac-').toFile() : null
        try {
            if (stage != null) spec.destinationDir = stage
            WorkResult result
            try {
                result = RustWorker.tryCompile(spec)
                if (result == null) result = super.execute(input)
            } catch (IOException failure) {
                if (incremental) spec.compileOptions.setSupportsIncrementalCompilationAfterFailure(true)
                throw new CompilationFailedException(failure)
            } catch (CompilationFailedException failure) {
                // No staged files reached dest. Gradle's CompileTransaction
                // can now roll back its own stash without a javac API result.
                if (incremental) spec.compileOptions.setSupportsIncrementalCompilationAfterFailure(true)
                throw failure
            }
            if (stage == null) return result
            stage.eachFileRecurse(groovy.io.FileType.FILES) { File f ->
                def target = dest.toPath().resolve(stage.toPath().relativize(f.toPath()))
                Files.createDirectories(target.parent)
                Files.move(f.toPath(), target, StandardCopyOption.REPLACE_EXISTING)
            }
            return result
        } finally {
            spec.destinationDir = dest
            if (stage != null) stage.deleteDir()
        }
    }
}

// Gradle calls the cleaning compiler only when it has selected a full rebuild.
// Use Gradle's own cleaner for disjoint groups of previously recorded outputs.
// Each parent is a protected root until all deletions have finished.
@CompileStatic
class RustFullClean<T extends JavaCompileSpec> extends CleaningJavaCompiler<T> {
    private static final ThreadPoolExecutor POOL = createPool()
    private static ThreadPoolExecutor createPool() {
        ThreadFactory factory = { Runnable job ->
            Thread thread = new Thread(job, 'rust-javac-clean')
            thread.daemon = true
            return thread
        } as ThreadFactory
        ThreadPoolExecutor pool = (ThreadPoolExecutor) Executors.newFixedThreadPool(4, factory)
        // Let an unused plugin classloader be reclaimed in a long-lived daemon.
        pool.setKeepAliveTime(60, TimeUnit.SECONDS)
        pool.allowCoreThreadTimeOut(true)
        return pool
    }

    private final TaskOutputsInternal outputs
    private final Deleter deleter

    RustFullClean(CleaningJavaCompiler<T> clean, TaskOutputsInternal outputs, Deleter deleter) {
        super(clean.compiler, outputs, deleter)
        this.outputs = outputs
        this.deleter = deleter
    }

    @Override WorkResult execute(T spec) {
        File dest = spec.destinationDir
        if (!(spec instanceof CommandLineJavaCompileSpec) ||
                !spec.compileOptions.compilerArgs.contains('-proc:none') ||
                spec.annotationProcessorPath || spec.modulePath || spec.compileOptions.headerOutputDirectory) {
            return super.execute(spec)
        }
        def root = dest.toPath().toAbsolutePath().normalize()
        File generated = spec.compileOptions.annotationProcessorGeneratedSourcesDirectory
        if (generated != null && (generated.toPath().startsWith(root) || root.startsWith(generated.toPath()))) {
            return super.execute(spec)
        }
        Set<File> previous = outputs.previousOutputFiles
        List<File> files = previous.findAll { File file ->
            file.name.endsWith('.class') && file.toPath().startsWith(root) &&
                    file.toPath() == file.toPath().normalize() && file.toPath() != root
        }.toList()
        if (files.size() < 128) return super.execute(spec)

        Map<File, List<File>> groups = files.groupBy { File f -> f.parentFile }
        List<Callable<Boolean>> jobs = []
        for (List<File> group : groups.values()) {
            // Split large packages too. No job may remove the shared parent.
            for (List<File> chunk : group.collate(32)) {
                List<File> part = chunk
                jobs.add({ -> StaleOutputCleaner.cleanOutputs(deleter, part, part[0].parentFile) } as Callable<Boolean>)
            }
        }
        boolean cleaned = false
        for (def result : POOL.invokeAll(jobs)) cleaned |= result.get()
        cleaned |= StaleOutputCleaner.cleanEmptyOutputDirectories(deleter, groups.keySet(), dest)
        System.out.println("rust-javac parallel cleanup classes=" + files.size())
        // Match CleaningJavaCompiler for everything except the already consumed
        // files. Only Gradle's recorded outputs are eligible for removal.
        Set<File> remaining = new HashSet<File>(previous)
        remaining.removeAll(files)
        cleaned |= StaleOutputCleaner.cleanOutputs(deleter, remaining, dest)
        if (generated != null) cleaned |= StaleOutputCleaner.cleanOutputs(deleter, remaining, generated)
        return getCompiler().execute(spec).or(WorkResults.didWork(cleaned))
    }
}

@CompileStatic
class RustIncrementalFactory extends IncrementalCompilerFactory {
    private final TaskOutputsInternal outputs
    private final Deleter deleter

    RustIncrementalFactory(TaskOutputsInternal outputs, Deleter deleter, ServiceRegistry services) {
        super(services.get(BuildOperationExecutor), services.get(StringInterner), services.get(ClassSetAnalyzer))
        this.outputs = outputs
        this.deleter = deleter
    }

    @Override
    <T extends JavaCompileSpec> Compiler<T> makeIncremental(CleaningJavaCompiler<T> clean,
            FileTree tree, RecompilationSpecProvider provider) {
        return super.makeIncremental(new RustFullClean<T>(clean, outputs, deleter), tree, provider)
    }
}

abstract class RustJavaCompile extends JavaCompile {
    private final RustIncrementalFactory factory = new RustIncrementalFactory(outputs, deleter, project.services)

    @Override protected IncrementalCompilerFactory getIncrementalCompilerFactory() { return factory }
}

class RustRetryPlugin implements Plugin<Project> {
    @Override
    void apply(Project project) {
        if (project.gradle.gradleVersion != '8.14.3') {
            project.logger.warn('Skipping rust-javac retry adapter. It requires Gradle 8.14.3 internals.')
            return
        }

        def rust = project.findProperty('rustJavac')
        if (rust && System.getenv('RUST_JAVAC_WORKER') && project.findProperty('rustJavacParallelClean') == 'true' &&
                JavaVersion.current().isCompatibleWith(JavaVersion.VERSION_21)) {
            // Opt in only for a lazily registered main Java task.
            project.tasks.replace('compileJava', RustJavaCompile)
        }
        project.tasks.withType(JavaCompile).configureEach { t ->
            def opts = t.options
            if (!rust || !opts.fork || opts.forkOptions.executable != rust ||
                    !opts.incremental || !opts.incrementalAfterFailure.getOrElse(true) ||
                    !opts.failOnError || opts.headerOutputDirectory.present ||
                    !opts.compilerArgs.contains('-proc:none')) {
                return
            }
            def factory = project.services.get(JavaCompilerFactory)
            def overrideSpec = JavaCompileExecutableUtils.getExecutableOverrideToolchainSpec(
                    t, project.services.get(PropertyFactory))
            def compiler = project.javaToolchains.compilerFor(overrideSpec)
            t.javaCompiler.set(compiler.map { c -> new RustRetryCompiler(c.metadata, factory) })
        }
    }
}
