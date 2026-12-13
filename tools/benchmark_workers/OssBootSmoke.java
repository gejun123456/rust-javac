import java.nio.file.*;
import java.util.*;
import org.springframework.boot.*;
import org.springframework.boot.builder.SpringApplicationBuilder;
import org.springframework.boot.context.properties.bind.*;
import org.springframework.boot.context.properties.source.MapConfigurationPropertySource;
import org.springframework.boot.convert.ApplicationConversionService;
import org.springframework.context.ConfigurableApplicationContext;
import org.springframework.context.annotation.*;
import org.springframework.core.convert.ConversionService;
import org.springframework.util.unit.DataSize;

public class OssBootSmoke {
 @Configuration(proxyBeanMethods=false)
 public static class Source {
  @Bean String auditedBean() { return "boot-bean-ok"; }
 }
 static void check(boolean ok,String msg) { if(!ok) throw new AssertionError(msg); }
 public static void main(String[] args) throws Exception {
  Path expected=Paths.get(args[0]).toRealPath();
  Class<?>[] own={SpringApplication.class,SpringBootVersion.class,SpringApplicationBuilder.class,Binder.class,ApplicationConversionService.class};
  for(Class<?> c:own) {
   Path actual=Paths.get(c.getProtectionDomain().getCodeSource().getLocation().toURI()).toRealPath();
   check(expected.equals(actual),"foreign own class "+c+" from "+actual);
  }
  check("3.5.8".equals(SpringBootVersion.getVersion()),"version");
  ApplicationArguments parsed=new DefaultApplicationArguments("--audit.flag=one","--audit.flag=two","plain");
  check(parsed.getOptionValues("audit.flag").equals(List.of("one","two")),"arguments");
  check(parsed.getNonOptionArgs().equals(List.of("plain")),"non-option");
  ConversionService conversion=ApplicationConversionService.getSharedInstance();
  check(conversion.convert("3MB",DataSize.class).toBytes()==3145728L,"data size conversion");
  MapConfigurationPropertySource source=new MapConfigurationPropertySource(Map.of("audit.count","42","audit.items[0]","a","audit.items[1]","b"));
  Binder binder=new Binder(source);
  check(binder.bind("audit.count",Integer.class).get()==42,"binder integer");
  check(binder.bind("audit.items",Bindable.listOf(String.class)).get().equals(List.of("a","b")),"binder list");
  try(ConfigurableApplicationContext context=new SpringApplicationBuilder(Source.class).web(WebApplicationType.NONE).bannerMode(Banner.Mode.OFF).logStartupInfo(false).properties("logging.level.root=OFF").run("--audit.option=ok")) {
   check("boot-bean-ok".equals(context.getBean(String.class)),"configuration bean");
   check("ok".equals(context.getEnvironment().getProperty("audit.option")),"environment");
   check(context.isActive(),"context active");
  }
  System.out.println("BOOT_AUDIT_OK version=3.5.8 ownOrigins=5 arguments=true conversion=true binding=true context=true");
 }
}
