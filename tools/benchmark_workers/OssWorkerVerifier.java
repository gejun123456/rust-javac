import java.io.*;
import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;

/** Benchmark-only verification, executed outside the timed compiler requests. */
public final class OssWorkerVerifier {
    public interface Echo { String echo(); }
    public static final class EchoTarget implements Echo {
        public String echo() { return "proxy-ok"; }
    }
    public static final class Bean {
        private String value;
        public String getValue() { return value; }
        public void setValue(String value) { this.value = value; }
    }
    static void check(boolean condition) {
        if (!condition) throw new AssertionError("functional smoke failed");
    }
    static Class<?> type(String name) throws Exception { return Class.forName(name); }
    static void smoke(String project) throws Exception {
        if (project.equals("spring-core")) {
            check(type("org.springframework.util.NumberUtils").getMethod("parseNumber", String.class, Class.class)
                .invoke(null, "42", Integer.class).equals(42));
        } else if (project.equals("spring-jcl")) {
            Object log = type("org.apache.commons.logging.LogFactory").getMethod("getLog", String.class)
                .invoke(null, "compiler-benchmark");
            check(type("org.apache.commons.logging.Log").isInstance(log));
            check(type("org.apache.commons.logging.Log").getMethod("isDebugEnabled").invoke(log) instanceof Boolean);
        } else if (project.equals("spring-aop")) {
            Class<?> factory = type("org.springframework.aop.framework.ProxyFactory");
            Object instance = factory.getConstructor().newInstance();
            factory.getMethod("setTarget", Object.class).invoke(instance, new EchoTarget());
            factory.getMethod("setInterfaces", Class[].class).invoke(instance, (Object) new Class<?>[]{Echo.class});
            Echo proxy = (Echo) factory.getMethod("getProxy").invoke(instance);
            check("proxy-ok".equals(proxy.echo()));
        } else if (project.equals("spring-expression")) {
            Object parser = type("org.springframework.expression.spel.standard.SpelExpressionParser").getConstructor().newInstance();
            Object expression = type("org.springframework.expression.ExpressionParser").getMethod("parseExpression", String.class)
                .invoke(parser, "40 + 2");
            check(type("org.springframework.expression.Expression").getMethod("getValue").invoke(expression).equals(42));
        } else if (project.equals("spring-beans")) {
            Bean bean = new Bean();
            Class<?> wrapper = type("org.springframework.beans.BeanWrapperImpl");
            Object instance = wrapper.getConstructor(Object.class).newInstance(bean);
            wrapper.getMethod("setPropertyValue", String.class, Object.class).invoke(instance, "value", "ok");
            check("ok".equals(bean.getValue()));
        } else if (project.equals("spring-context")) {
            Class<?> context = type("org.springframework.context.support.GenericApplicationContext");
            Object instance = context.getConstructor().newInstance();
            Bean bean = new Bean();
            Object factory = context.getMethod("getBeanFactory").invoke(instance);
            type("org.springframework.beans.factory.support.DefaultListableBeanFactory")
                .getMethod("registerSingleton", String.class, Object.class).invoke(factory, "probe", bean);
            try {
                context.getMethod("refresh").invoke(instance);
                check(context.getMethod("getBean", String.class).invoke(instance, "probe") == bean);
            } finally { context.getMethod("close").invoke(instance); }
        } else if (project.equals("guava")) {
            List<?> list = (List<?>) type("com.google.common.collect.ImmutableList")
                .getMethod("of", Object.class, Object.class, Object.class).invoke(null, 1, 2, 3);
            check(list.size() == 3 && list.get(1).equals(2));
        } else if (project.equals("assertj-core")) {
            Object assertion = type("org.assertj.core.api.Assertions").getMethod("assertThat", Object.class).invoke(null, "ok");
            type("org.assertj.core.api.AbstractAssert").getMethod("isEqualTo", Object.class).invoke(assertion, "ok");
        } else if (project.equals("jackson-databind")) {
            Class<?> mapper = type("com.fasterxml.jackson.databind.ObjectMapper");
            Object node = mapper.getMethod("readTree", String.class).invoke(mapper.getConstructor().newInstance(), "{\"answer\":42}");
            Class<?> tree = type("com.fasterxml.jackson.databind.JsonNode");
            check(tree.getMethod("asInt").invoke(tree.getMethod("get", String.class).invoke(node, "answer")).equals(42));
        } else if (project.equals("mybatis-3")) {
            Class<?> parser = type("org.apache.ibatis.parsing.XPathParser");
            Object instance = parser.getConstructor(String.class).newInstance("<root value=\"ok\"/>");
            check("ok".equals(parser.getMethod("evalString", String.class).invoke(instance, "/root/@value")));
        } else if (project.equals("netty-common")) {
            Class<?> ascii = type("io.netty.util.AsciiString");
            Object instance = ascii.getMethod("of", CharSequence.class).invoke(null, "ABC");
            check(ascii.getMethod("contentEqualsIgnoreCase", CharSequence.class).invoke(instance, "abc").equals(true));
        } else if (project.equals("commons-lang")) {
            check("cba".equals(type("org.apache.commons.lang3.StringUtils").getMethod("reverse", String.class).invoke(null, "abc")));
        } else if (project.equals("commons-text")) {
            check("&lt;x&gt;".equals(type("org.apache.commons.text.StringEscapeUtils").getMethod("escapeHtml4", String.class).invoke(null, "<x>")));
        } else if (project.equals("commons-csv")) {
            Class<?> format = type("org.apache.commons.csv.CSVFormat");
            Object parser = format.getMethod("parse", Reader.class).invoke(format.getField("DEFAULT").get(null), new StringReader("a,b\n"));
            try {
                Object record = ((Iterable<?>) parser).iterator().next();
                check("a".equals(type("org.apache.commons.csv.CSVRecord").getMethod("get", int.class).invoke(record, 0)));
            } finally { ((Closeable) parser).close(); }
        } else if (project.equals("commons-io")) {
            check("txt".equals(type("org.apache.commons.io.FilenameUtils").getMethod("getExtension", String.class).invoke(null, "a.txt")));
        } else if (project.equals("gson")) {
            Class<?> gson = type("com.google.gson.Gson");
            check("{\"answer\":42}".equals(gson.getMethod("toJson", Object.class).invoke(gson.getConstructor().newInstance(), Collections.singletonMap("answer", 42))));
        } else if (project.equals("petclinic")) {
            Class<?> owner = type("org.springframework.samples.petclinic.owner.Owner");
            Object instance = owner.getConstructor().newInstance();
            owner.getMethod("setFirstName", String.class).invoke(instance, "Ada");
            check("Ada".equals(owner.getMethod("getFirstName").invoke(instance)));
        } else if (project.startsWith("ruoyi-")) {
            check("hello warm".equals(type("com.ruoyi.common.utils.StringUtils")
                .getMethod("format", String.class, Object[].class).invoke(null, "hello {}", new Object[]{"warm"})));
        } else if (!project.equals("spring-boot-core")) {
            throw new IllegalArgumentException("No functional smoke for " + project);
        }
    }
    public static void main(String[] args) throws Exception {
        Path expected = Paths.get(args[0]).toRealPath();
        int count = 0;
        for (String name : Files.readAllLines(Paths.get(args[1]))) {
            if (name.trim().isEmpty()) continue;
            Class<?> c = Class.forName(name, false, OssWorkerVerifier.class.getClassLoader());
            Path actual = Paths.get(c.getProtectionDomain().getCodeSource().getLocation().toURI()).toRealPath();
            if (!actual.equals(expected)) throw new AssertionError("Foreign target class: " + name);
            c.getDeclaredFields(); c.getDeclaredMethods(); c.getDeclaredConstructors(); count++;
        }
        check(count > 0);
        check(type("OssBenchmarkProbe").getMethod("marker").invoke(null).equals(Integer.valueOf(args[3])));
        smoke(args[2]);
        System.out.println("VERIFIED_MAIN_CLASSES=" + count + " ORIGINS_OK=true SMOKE_OK=true");
    }
}
