import org.apache.shiro.authz.annotation.RequiresPermissions;

public class AnnotationArray {
    @RequiresPermissions(value = { "read", "write" })
    public void action() {
    }
}
