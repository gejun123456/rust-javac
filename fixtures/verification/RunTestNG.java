import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import org.testng.IConfigurationListener;
import org.testng.ITestListener;
import org.testng.ITestResult;
import org.testng.TestNG;

/** Native framework bridge. All test classes must come from the branch's own compiler output. */
public final class RunTestNG implements ITestListener, IConfigurationListener {
    private final List<String> tests = Collections.synchronizedList(new ArrayList<>());
    private final List<String> configurations = Collections.synchronizedList(new ArrayList<>());
    private int bad;

    private static String quote(String text) {
        if (text == null) return "null";
        StringBuilder value = new StringBuilder("\"");
        for (int i = 0; i < text.length(); i++) {
            char c = text.charAt(i);
            if (c == '"' || c == '\\') value.append('\\').append(c);
            else if (c < 32) value.append(String.format("\\u%04x", (int)c));
            else value.append(c);
        }
        return value.append('"').toString();
    }

    private static String identity(ITestResult result) {
        Method method = result.getMethod().getConstructorOrMethod().getMethod();
        StringBuilder id = new StringBuilder(result.getTestClass().getName()).append(':');
        if (method == null) return id.append(result.getName()).toString();
        id.append(method.getDeclaringClass().getName()).append('#').append(method.getName()).append('(');
        for (Class<?> type : method.getParameterTypes()) id.append(type.getName()).append(';');
        return id.append(')').toString();
    }

    private synchronized void record(List<String> into, ITestResult result, String status) {
        Throwable thrown = result.getThrowable();
        into.add("{\"id\":" + quote(identity(result)) + ",\"status\":" + quote(status)
                + ",\"throwable\":" + quote(thrown == null ? null : thrown.getClass().getName()) + "}");
        if (!status.equals("passed")) bad++;
    }

    public void onTestSuccess(ITestResult result) { record(tests, result, "passed"); }
    public void onTestFailure(ITestResult result) { record(tests, result, "failed"); }
    public void onTestSkipped(ITestResult result) { record(tests, result, "skipped"); }
    public void onTestFailedButWithinSuccessPercentage(ITestResult result) { record(tests, result, "percentage_failure"); }
    public void onConfigurationSuccess(ITestResult result) { record(configurations, result, "passed"); }
    public void onConfigurationFailure(ITestResult result) { record(configurations, result, "failed"); }
    public void onConfigurationSkip(ITestResult result) { record(configurations, result, "skipped"); }

    private static String origin(Class<?> type) {
        return type.getProtectionDomain().getCodeSource().getLocation().toExternalForm();
    }

    public static void main(String[] args) throws Exception {
        if (args.length != 2) throw new IllegalArgumentException("expected test class and result file");
        Class<?> subject = Class.forName(args[0]);
        RunTestNG listener = new RunTestNG();
        TestNG testng = new TestNG();
        testng.setUseDefaultListeners(false);
        testng.setVerbose(0);
        testng.setPreserveOrder(true);
        testng.setTestClasses(new Class<?>[]{subject});
        testng.addListener(listener);
        testng.run();
        Collections.sort(listener.tests);
        Collections.sort(listener.configurations);
        int status = testng.getStatus();
        String report = "{\"schema\":1,\"engine\":\"TestNG\",\"engineStatus\":" + status
                + ",\"targetClass\":" + quote(subject.getName())
                + ",\"targetOrigin\":" + quote(origin(subject))
                + ",\"engineOrigin\":" + quote(origin(TestNG.class))
                + ",\"tests\":[" + String.join(",", listener.tests)
                + "],\"configurations\":[" + String.join(",", listener.configurations) + "]}";
        Files.writeString(Path.of(args[1]), report + "\n", StandardCharsets.UTF_8);
        if (status != 0 || listener.bad != 0 || listener.tests.isEmpty()) System.exit(1);
    }
}
