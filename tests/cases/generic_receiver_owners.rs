use rusty_javac::{CompilerConfig, compile};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn tool(home: &Path, name: &str) -> PathBuf {
    home.join("bin")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn check(source: &str) {
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME must point to JDK21"));
    for release in [8, 21] {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "rust-generic-receiver-{}-{stamp}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("GenericReceiverOwners.java");
        fs::write(&file, source).unwrap();
        let native_dir = root.join("javac");
        let rust_dir = root.join("rust");
        let native = Command::new(tool(&home, "javac"))
            .args([
                "--release",
                &release.to_string(),
                "-encoding",
                "UTF-8",
                "-proc:none",
                "-d",
            ])
            .arg(&native_dir)
            .arg(&file)
            .output()
            .unwrap();
        assert!(
            native.status.success(),
            "javac release {release}: {}\n{source}",
            String::from_utf8_lossy(&native.stderr)
        );
        let mut config = CompilerConfig::new();
        config.java_version = release;
        config.source_files = vec![file.to_string_lossy().into_owned()];
        config.output_dir = rust_dir.to_string_lossy().into_owned();
        compile(config).unwrap_or_else(|errors| {
            panic!("Rust release {release}: {}\n{source}", errors.join("\n"))
        });
        let bytes = fs::read(rust_dir.join("GenericReceiverOwners.class")).unwrap();
        assert_eq!(
            u16::from_be_bytes([bytes[6], bytes[7]]),
            release as u16 + 44
        );
        let mut runtimes = vec![home.clone()];
        if release == 8 {
            runtimes.push(PathBuf::from(
                std::env::var_os("JAVA8_HOME").expect("JAVA8_HOME is required"),
            ));
        }
        for runtime in runtimes {
            let execute = |classes: &Path| {
                let output = Command::new(tool(&runtime, "java"))
                    .args(["-Xverify:all", "-cp"])
                    .arg(classes)
                    .arg("GenericReceiverOwners")
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "JVM {runtime:?}, classes={classes:?}: {}\n{source}",
                    String::from_utf8_lossy(&output.stderr)
                );
                output.stdout
            };
            assert_eq!(
                execute(&rust_dir),
                execute(&native_dir),
                "runtime mismatch for release {release}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn throwable_members_on_generic_and_multicatch_receivers_verify_without_widening() {
    // Guava's X extends Exception and Spring Beans' multi-catch both call
    // inherited Throwable methods with a more specific Exception receiver.
    // The pending outer-call operands ensure the inner invocation is checked
    // with a nonempty operand-stack prefix, as in DisposableBeanAdapter.
    check(
        r#"import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.concurrent.ExecutionException;
public class GenericReceiverOwners {
 static <X extends Exception> X withCause(X instance, Throwable cause) {
  if (instance.getCause() == null) instance.initCause(cause);
  return instance;
 }
 static void throwing(boolean invocation) throws InvocationTargetException, ExecutionException {
  if (invocation) throw new InvocationTargetException(new IllegalArgumentException("invocation"));
  throw new ExecutionException(new IllegalArgumentException("execution"));
 }
 void accept(Method method, Throwable cause) { System.out.println(method.getName() + ":" + cause.getMessage()); }
 void destroy(Method method, boolean invocation) {
  try { throwing(invocation); }
  catch (InvocationTargetException | ExecutionException failure) {
   accept(method, failure.getCause());
  }
 }
 public static void main(String[] args) throws Exception {
  Throwable cause = new Throwable("cause");
  IllegalArgumentException failure = withCause(new IllegalArgumentException("exception"), cause);
  System.out.println(failure.getMessage());
  System.out.println(failure.getCause() == cause);
  GenericReceiverOwners owner = new GenericReceiverOwners();
  Method method = GenericReceiverOwners.class.getDeclaredMethod("throwing", boolean.class);
  owner.destroy(method, true); owner.destroy(method, false);
 }
}
"#,
    );
}

#[test]
fn inherited_generic_receiver_members_keep_their_declared_return_descriptor() {
    // Mirrors Jackson CreatorCollector._fixAccess: the method is inherited
    // from Annotated, the receiver is T extends AnnotatedMember, and the
    // concrete implementation narrows the return type covariantly.
    check(
        r#"import java.lang.reflect.AnnotatedElement;
import java.lang.reflect.Constructor;
import java.lang.reflect.Member;
public class GenericReceiverOwners {
 static abstract class Annotated { public abstract AnnotatedElement getAnnotated(); }
 static abstract class AnnotatedMember extends Annotated {}
 static final class Concrete extends AnnotatedMember {
  private final Constructor<?> constructor;
  Concrete(Constructor<?> constructor) { this.constructor = constructor; }
  public Constructor<?> getAnnotated() { return constructor; }
 }
 private <T extends AnnotatedMember> T fixAccess(T member) {
  if (member != null) checkAccess((Member) member.getAnnotated(), true);
  return member;
 }
 private static void checkAccess(Member member, boolean force) {
  System.out.println(member.getName() + ":" + force);
 }
 public static void main(String[] args) throws Exception {
  GenericReceiverOwners owner = new GenericReceiverOwners();
  Concrete input = new Concrete(GenericReceiverOwners.class.getDeclaredConstructor());
  Concrete result = owner.fixAccess(input);
  System.out.println(result == input);
  System.out.println(result.getAnnotated().getName());
  System.out.println(owner.fixAccess((Concrete) null) == null);
 }
}
"#,
    );
}
