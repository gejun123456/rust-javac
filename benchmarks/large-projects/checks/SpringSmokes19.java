import java.lang.reflect.*;
import java.lang.instrument.Instrumentation;
import java.util.*;
import java.util.concurrent.atomic.AtomicInteger;
import java.nio.charset.StandardCharsets;
import org.springframework.core.task.VirtualThreadTaskExecutor;
import org.springframework.mail.SimpleMailMessage;
import org.springframework.transaction.interceptor.DefaultTransactionAttribute;
import org.springframework.jdbc.core.namedparam.NamedParameterUtils;
import org.springframework.jdbc.core.namedparam.MapSqlParameterSource;
import org.springframework.messaging.handler.CompositeMessageCondition;
import org.springframework.messaging.handler.DestinationPatternsMessageCondition;
import org.springframework.http.*;
import org.springframework.web.servlet.ModelAndView;
import org.springframework.web.reactive.function.server.ServerResponse;
import org.springframework.web.socket.TextMessage;
import org.springframework.orm.ObjectOptimisticLockingFailureException;
import org.springframework.oxm.jaxb.Jaxb2Marshaller;
import org.springframework.jms.UncategorizedJmsException;
import org.springframework.r2dbc.core.binding.BindMarkersFactory;
import org.springframework.instrument.InstrumentationSavingAgent;
import org.springframework.util.LinkedMultiValueMap;
import org.springframework.http.codec.multipart.Part;
import org.springframework.web.server.ServerWebExchange;
import reactor.core.publisher.Mono;

public class SpringSmokes19 {
    interface Probe { String run() throws Exception; }
    static int passed, failed;
    static void check(boolean ok) { if (!ok) throw new AssertionError("Unexpected value"); }
    static void probe(String name, Probe test) {
        try {
            String value = test.run();
            passed++;
            System.out.println("SMOKE\t" + name + "\tOK\t" + value);
        } catch (Throwable e) {
            failed++;
            System.out.println("SMOKE\t" + name + "\tFAIL\t" + e.toString().split("\\R",2)[0]);
            System.err.println("FAILED " + name);
            e.printStackTrace();
        }
    }
    @SuppressWarnings("deprecation")
    public static void main(String[] args) {
        for (String module : List.of("spring-jcl", "spring-core", "spring-beans", "spring-aop", "spring-expression", "spring-context"))
            probe(module, () -> { OssWorkerVerifier.smoke(module); return "verified"; });
        probe("spring-core/virtual-thread", () -> {
            var e = new VirtualThreadTaskExecutor("verify-");
            Thread thread = e.getVirtualThreadFactory().newThread(() -> {});
            check((boolean) Thread.class.getMethod("isVirtual").invoke(thread));
            check(thread.getName().startsWith("verify-"));
            return "java21 virtual thread";
        });
        probe("spring-context-support", () -> {
            var first = new SimpleMailMessage();
            first.setSubject("spring"); first.setTo("test@example.invalid");
            var copy = new SimpleMailMessage(first);
            first.setSubject("changed");
            check(copy.getSubject().equals("spring") && copy.getTo()[0].equals("test@example.invalid"));
            return copy.getSubject();
        });
        probe("spring-tx", () -> {
            var attr = new DefaultTransactionAttribute();
            attr.setTimeoutString("42");
            attr.resolveAttributeStrings(null);
            check(attr.getTimeout()==42 && attr.rollbackOn(new IllegalArgumentException()) && !attr.rollbackOn(new Exception()));
            return "timeout=42,rollback=runtime-only";
        });
        probe("spring-jdbc", () -> {
            var parsed = NamedParameterUtils.parseSqlStatement("select * from t where id in (:ids) and code=:code");
            var input = new MapSqlParameterSource("ids", List.of(1,2)).addValue("code","x");
            String sql = NamedParameterUtils.substituteNamedParameters(parsed, input);
            check(sql.equals("select * from t where id in (?, ?) and code=?"));
            return sql;
        });
        probe("spring-messaging", () -> {
            var a = new CompositeMessageCondition(new DestinationPatternsMessageCondition("/api"));
            var b = new CompositeMessageCondition(new DestinationPatternsMessageCondition("/items"));
            var patterns = a.combine(b).getCondition(DestinationPatternsMessageCondition.class).getPatterns();
            check(patterns.equals(Set.of("/api/items")));
            return patterns.toString();
        });
        probe("spring-web", () -> {
            check(HttpStatus.OK.value()==200 && HttpStatus.OK.is2xxSuccessful());
            check(HttpStatus.valueOf(103) == HttpStatus.EARLY_HINTS && HttpStatus.CHECKPOINT.value()==103);
            check(HttpStatus.resolve(999)==null && HttpStatus.Series.resolve(404)==HttpStatus.Series.CLIENT_ERROR);
            Deprecated d = HttpStatus.class.getField("CHECKPOINT").getAnnotation(Deprecated.class);
            check(d!=null && d.since().equals("6.0.5") && !d.forRemoval());
            return "HttpStatus enums="+HttpStatus.values().length+",103="+HttpStatus.valueOf(103).name()+",CHECKPOINT deprecated since="+d.since();
        });
        probe("spring-web/readonly-headers", () -> {
            var headers = new HttpHeaders();
            headers.add("X-First","alpha"); headers.add("X-Second","beta");
            var entries = HttpHeaders.readOnlyHttpHeaders(headers).entrySet();
            check(entries.size()==2 && entries.iterator().next().getKey().equals("X-First"));
            try { entries.clear(); throw new AssertionError("mutable set"); }
            catch (UnsupportedOperationException expected) {}
            return entries.toString();
        });
        probe("spring-web/multipart-cleanup", () -> {
            var deleted = new AtomicInteger();
            var loader = SpringSmokes19.class.getClassLoader();
            var part = (Part)Proxy.newProxyInstance(loader, new Class<?>[]{Part.class}, (p,m,a)->{
                if (m.getName().equals("delete")) return Mono.fromRunnable(deleted::incrementAndGet);
                throw new UnsupportedOperationException(m.toString());
            });
            var parts = new LinkedMultiValueMap<String,Part>();
            parts.add("first",part); parts.add("second",part);
            var exchange = (ServerWebExchange)Proxy.newProxyInstance(loader,new Class<?>[]{ServerWebExchange.class},(p,m,a)->{
                if (m.getName().equals("getMultipartData")) return Mono.just(parts);
                if (m.isDefault()) return InvocationHandler.invokeDefault(p,m,a);
                throw new UnsupportedOperationException(m.toString());
            });
            exchange.cleanupMultipart().block();
            check(deleted.get()==2);
            return "deleted="+deleted;
        });
        probe("spring-webmvc", () -> {
            var result = new ModelAndView("items","id",42);
            check(result.getViewName().equals("items") && result.getModel().get("id").equals(42));
            result.clear(); check(result.wasCleared());
            return "model=42,cleared";
        });
        probe("spring-webflux", () -> {
            var response = ServerResponse.ok().header("X-Id","42").build().block();
            check(response.statusCode().value()==200 && response.headers().getFirst("X-Id").equals("42"));
            return response.statusCode().toString();
        });
        probe("spring-websocket", () -> {
            var m = new TextMessage("hello".getBytes(StandardCharsets.UTF_8));
            check(m.getPayloadLength()==5 && m.getPayload().equals("hello") && m.isLast());
            return m.getPayload();
        });
        probe("spring-orm", () -> {
            var ex = new ObjectOptimisticLockingFailureException(String.class,42);
            check(ex.getPersistentClass()==String.class && ex.getIdentifier().equals(42));
            return ex.getPersistentClassName()+"#"+ex.getIdentifier();
        });
        probe("spring-oxm", () -> {
            var mapper = new Jaxb2Marshaller();
            mapper.setContextPaths("a.b","c.d");
            check(mapper.getContextPath().equals("a.b:c.d"));
            return mapper.getContextPath();
        });
        probe("spring-jms", () -> {
            var root = new RuntimeException("sample");
            var ex = new UncategorizedJmsException("outer",root);
            check(ex.getRootCause()==root && ex.contains(RuntimeException.class));
            return ex.getRootCause().getMessage();
        });
        probe("spring-r2dbc", () -> {
            var markers = BindMarkersFactory.indexed("$",1).create();
            String value = markers.next().getPlaceholder()+","+markers.next().getPlaceholder();
            check(value.equals("$1,$2"));
            return value;
        });
        probe("spring-instrument", () -> {
            var fake = (Instrumentation)Proxy.newProxyInstance(SpringSmokes19.class.getClassLoader(),
                new Class<?>[]{Instrumentation.class}, (p,m,a)->{throw new AssertionError(m);});
            check(InstrumentationSavingAgent.getInstrumentation()==null);
            InstrumentationSavingAgent.premain("",fake);
            check(InstrumentationSavingAgent.getInstrumentation()==fake);
            InstrumentationSavingAgent.agentmain("",null);
            check(InstrumentationSavingAgent.getInstrumentation()==null);
            return "save/reset";
        });
        System.out.println("SMOKES_PASSED=" + passed + " FAILED=" + failed);
        if (failed != 0) System.exit(1);
    }
}
