import java.lang.annotation.Annotation;
import java.lang.reflect.*;
import java.util.*;
import org.springframework.core.annotation.AnnotatedElementUtils;
import org.springframework.web.bind.annotation.RequestMapping;

/** Metadata and pure utility checks; never starts Spring or opens a database. */
public class RuoYiSmoke {
    private static String value(Object value) throws Exception {
        if (value == null) return "null";
        if (value.getClass().isArray()) {
            List<String> values = new ArrayList<String>();
            for (int i = 0; i < Array.getLength(value); i++) values.add(value(Array.get(value, i)));
            return values.toString();
        }
        if (value instanceof Class) return ((Class<?>) value).getName();
        if (value instanceof Annotation) {
            Annotation annotation = (Annotation) value;
            List<String> values = new ArrayList<String>();
            for (Method element : annotation.annotationType().getDeclaredMethods())
                values.add(element.getName() + "=" + value(element.invoke(annotation)));
            Collections.sort(values);
            return annotation.annotationType().getName() + values;
        }
        if (value instanceof Enum) return ((Enum<?>) value).getDeclaringClass().getName() + "." + ((Enum<?>) value).name();
        return String.valueOf(value);
    }
    private static void annotations(String prefix, Annotation[] values, List<String> lines) throws Exception {
        for (Annotation annotation : values) lines.add(prefix + " " + value(annotation));
    }
    public static void main(String[] args) throws Exception {
        List<String> lines = new ArrayList<String>();
        Class<?> scheduler = Class.forName("com.ruoyi.framework.shiro.web.session.SpringSessionValidationScheduler", false, RuoYiSmoke.class.getClassLoader());
        boolean volatileEnabled = Modifier.isVolatile(scheduler.getDeclaredField("enabled").getModifiers());
        if (!volatileEnabled) throw new AssertionError("scheduler.enabled lost volatile");
        lines.add("contract scheduler.enabled volatile=" + volatileEnabled);
        Class<?> session = Class.forName("com.ruoyi.framework.shiro.session.OnlineSession", false, RuoYiSmoke.class.getClassLoader());
        boolean transientChanged = Modifier.isTransient(session.getDeclaredField("attributeChanged").getModifiers());
        if (!transientChanged || java.io.ObjectStreamClass.lookup(session).getField("attributeChanged") != null)
            throw new AssertionError("session.attributeChanged serialization contract changed");
        lines.add("contract session.attributeChanged transient=" + transientChanged);
        for (String name : new String[] {
            "com.ruoyi.RuoYiApplication", "com.ruoyi.web.controller.system.SysUserController",
            "com.ruoyi.common.core.domain.entity.SysUser", "com.ruoyi.common.annotation.Excel",
            "com.ruoyi.common.annotation.Log", "com.ruoyi.framework.config.DruidConfig"
        }) {
            Class<?> type = Class.forName(name, false, RuoYiSmoke.class.getClassLoader());
            annotations(name, type.getDeclaredAnnotations(), lines);
            for (Field field : type.getDeclaredFields()) {
                String key = name + "." + field.getName();
                annotations(key, field.getDeclaredAnnotations(), lines);
                annotations(key + "/type", field.getAnnotatedType().getAnnotations(), lines);
                if (!field.isSynthetic()) lines.add(key + "/generic " + field.getGenericType().getTypeName());
            }
            for (Method method : type.getDeclaredMethods()) {
                if (method.isSynthetic()) continue;
                String key = name + "." + method.getName() + Arrays.toString(method.getParameterTypes());
                annotations(key, method.getDeclaredAnnotations(), lines);
                annotations(key + "/return", method.getAnnotatedReturnType().getAnnotations(), lines);
                Annotation[][] parameters = method.getParameterAnnotations();
                for (int i = 0; i < parameters.length; i++) annotations(key + "/param" + i, parameters[i], lines);
                if (method.getDefaultValue() != null) lines.add(key + "/default " + value(method.getDefaultValue()));
                RequestMapping mapping = AnnotatedElementUtils.findMergedAnnotation(method, RequestMapping.class);
                if (mapping != null) lines.add(key + "/spring-route " + value(mapping));
            }
        }
        lines.add("camel " + com.ruoyi.common.utils.StringUtils.toCamelCase("hello_world"));
        lines.add("underscore " + com.ruoyi.common.utils.StringUtils.toUnderScoreCase("helloWorld"));
        lines.add("format " + com.ruoyi.common.utils.StringUtils.format("hello {} {}", "Java", 8));
        lines.add("convert " + com.ruoyi.common.core.text.Convert.toInt("42"));
        lines.add("date " + com.ruoyi.common.utils.DateUtils.parseDateToStr("yyyy-MM-dd", new Date(0)));
        Collections.sort(lines);
        for (String line : lines) System.out.println(line);
        System.out.println("SMOKE_SUMMARY lines=" + lines.size());
    }
}
