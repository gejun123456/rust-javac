// Native oracle inputs: javac 8 and 21 agree on every expected outcome.
const SOURCE_CASES: &[(&str, &str, bool)] = &[
    ("classMethodShadowBound", r#"class VariableIdentity<S>{<Z extends S>void take(Z x){}<S>void bad(S x){take(x);}}"#, false),
    ("classMethodShadowInner", r#"class VariableIdentity<S>{class Inner{<Z extends S>void take(Z x){}}<S>void bad(Inner i,S x){i.take(x);}}"#, false),
    ("classMethodShadowReturn", r#"class VariableIdentity<S>{S field;<S>S bad(S x){return field;}}"#, false),
    ("classMethodShadowBoundedReturn", r#"class VariableIdentity<S>{S field;<S extends Number>S bad(S x){return field;}}"#, false),
    ("classMethodShadowPositive", r#"class VariableIdentity<S>{<S>S id(S x){return x;}static<X>X ok(VariableIdentity<String> v,X x){return v.id(x);}}"#, true),
    ("constructorShadowReturn", r#"class VariableIdentity<S>{S field;<S>VariableIdentity(S x){S y=field;}}"#, false),
    ("constructorShadowPositive", r#"class VariableIdentity<S>{<S>VariableIdentity(S x){}static void ok(){new VariableIdentity<String>(1);}}"#, true),
    ("constructorClassBound", r#"class VariableIdentity<S>{<Z extends S>VariableIdentity(Z x){}static<S>void bad(S x){new VariableIdentity<String>(x);}}"#, false),
    ("rawConstructorBound", r#"class VariableIdentity<E>{<U extends Number>VariableIdentity(U x){}static void bad(){new VariableIdentity("bad");}}"#, false),
    ("properExplicitConstructor", r#"class VariableIdentity<E>{<U extends Number>VariableIdentity(U x){}static void ok(){new <Integer>VariableIdentity<String>(1);}}"#, true),
    ("staticMethodShadow", r#"class VariableIdentity<S>{static<S>S id(S x){return x;}static<X>X ok(X x){return VariableIdentity.id(x);}}"#, true),
    ("chooseDistinctCaller", r#"class VariableIdentity{static<A,B extends A>A choose(A a,B b){return b;}static<X>X bad(X x){return choose(x,1);}}"#, false),
    ("chooseSameCaller", r#"class VariableIdentity{static<A,B extends A>A choose(A a,B b){return b;}static<A>A bad(A x){return choose(x,1);}}"#, false),
    ("chooseBoundedCaller", r#"class VariableIdentity{static<A,B extends A>A choose(A a,B b){return b;}static<X extends Number>X bad(X x){return choose(x,1);}}"#, false),
    ("chooseFinalBoundCaller", r#"class VariableIdentity{static<A,B extends A>A choose(A a,B b){return b;}static<X extends Integer>X bad(X x){return choose(x,1);}}"#, false),
    ("chooseObjectTarget", r#"class VariableIdentity{static<A,B extends A>A choose(A a,B b){return b;}static<X>Object ok(X x){return choose(x,1);}}"#, true),
    ("voidDistinctCaller", r#"class VariableIdentity{static<A,B extends A>void invocation(A a,B b){}static<X>void ok(X x){invocation(x,1);}}"#, true),
    ("voidSameCaller", r#"class VariableIdentity{static<A,B extends A>void invocation(A a,B b){}static<A>void ok(A x){invocation(x,1);}}"#, true),
    ("repeatedGenericCalls", r#"class VariableIdentity{static<T>T id(T x){return x;}void ok(){String a=id("a");Integer b=id(1);}}"#, true),
    ("nestedGenericCalls", r#"class VariableIdentity{static<T>T id(T x){return x;}static<T>T ok(T x){return id(id(x));}}"#, true),
    ("sameNameDifferentMethod", r#"class VariableIdentity{static<T>T id(T x){return x;}static<T>T bad(T x){return id(1);}}"#, false),
    ("differentNameDifferentMethod", r#"class VariableIdentity{static<T>T id(T x){return x;}static<X>X bad(X x){return id(1);}}"#, false),
    ("shadowMethodReference", r#"class VariableIdentity<S>{<S>S id(S x){return x;}static<X>X ok(VariableIdentity<String> o,X x){java.util.function.Function<X,X> f=o::id;return f.apply(x);}}"#, true),
    ("alphaMethodOverride", r#"class Base{<X>X id(X x){return x;}}class VariableIdentity extends Base{@Override<Y>Y id(Y y){return y;}}"#, true),
    ("alphaBoundedOverride", r#"class Base{<X extends Number>X id(X x){return x;}}class VariableIdentity extends Base{@Override<Y extends Number>Y id(Y y){return y;}}"#, true),
    ("alphaIncompatibleOverride", r#"class Base{<X extends Number>X id(X x){return x;}}class VariableIdentity extends Base{@Override<Y extends Integer>Y id(Y y){return y;}}"#, false),
    ("forwardMethodBounds", r#"class VariableIdentity{static<A extends B,B extends Number>A id(A a,B b){return a;}static<X extends Number>X ok(X x){return id(x,x);}}"#, true),
    ("shadowedClassBoundRetainsDeclaration", r#"class VariableIdentity<S,E extends S>{E value;<S extends Number>E id(){return value;}static void ok(VariableIdentity<String,String> v){String value=v.<Integer>id();}}"#, true),
];
const BINARY_CASES: &[(&str, &str, bool)] = &[
    ("fieldMethodShadowBound", r#"import ids.Library;class VariableIdentity<S>{Library<S> library;<S>void bad(S x){library.take(x);}}"#, false),
    ("fieldMethodShadowReturn", r#"import ids.Library;class VariableIdentity<S>{Library<S> library;<S>S bad(){return library.field;}}"#, false),
    ("innerMethodShadowBound", r#"import ids.Library;class VariableIdentity<S>{Library<S>.Inner inner;<S>void bad(S x){inner.take(x);}}"#, false),
    ("externalMethodOwnVariable", r#"import ids.Library;class VariableIdentity{static<S>void ok(Library<S> lib,S x){lib.take(x);}}"#, true),
    ("externalInnerMethodOwnVariable", r#"import ids.Library;class VariableIdentity{static<S>void ok(Library<S>.Inner lib,S x){lib.take(x);}}"#, true),
    ("calleeMethodShadowsClass", r#"import ids.Library;class VariableIdentity{static<X>X ok(Library<String> lib,X x){return lib.id(x);}}"#, true),
    ("loadedChooseDistinctCaller", r#"import ids.Library;class VariableIdentity{static<X>X bad(X x){return Library.choose(x,1);}}"#, false),
    ("loadedChooseSameCaller", r#"import ids.Library;class VariableIdentity{static<A>A bad(A x){return Library.choose(x,1);}}"#, false),
    ("loadedAlphaOverride", r#"import ids.Library;class VariableIdentity extends Library.Base{@Override public<Y extends Number>Y id(Y x){return x;}}"#, true),
    ("loadedAlphaBadOverride", r#"import ids.Library;class VariableIdentity extends Library.Base{@Override public<Y extends Integer>Y id(Y x){return x;}}"#, false),
    ("rawMethodResult", r#"import ids.Library;class VariableIdentity{void bad(Library raw){Integer x=raw.id(1);}}"#, false),
    ("properExplicitConstructor", r#"import ids.Library;class VariableIdentity{void ok(){new <Integer>Library<String>(1);}}"#, true),
    ("loadedShadowedClassBound", r#"import ids.Library;class VariableIdentity{void ok(Library.Dependent<String,String> value){String result=value.<Integer>id();}}"#, true),
];

const STREAM_CASES: &[(&str, &str)] = &[
    ("class_t", r#"import java.util.*;import java.util.stream.*;
class Probe<T> {
 static class Excel {int sort(){return 0;}}
 List<Object[]> fields;
 void sort(){fields=fields.stream().sorted(Comparator.comparing(objects -> ((Excel)objects[1]).sort())).collect(Collectors.toList());}
public static void main(String[]args){Probe<String> value=new Probe<String>();value.fields=Arrays.<Object[]>asList(new Object[]{"second",new Excel()},new Object[]{"first",new Excel()});value.sort();System.out.println(value.fields.size());System.out.println(value.fields.get(0)[0]);}}
"#),
    ("class_x", r#"import java.util.*;import java.util.stream.*;
class Probe<X> {
 static class Excel {int sort(){return 0;}}
 List<Object[]> fields;
 void sort(){fields=fields.stream().sorted(Comparator.comparing(objects -> ((Excel)objects[1]).sort())).collect(Collectors.toList());}
public static void main(String[]args){Probe<String> value=new Probe<String>();value.fields=Arrays.<Object[]>asList(new Object[]{"second",new Excel()},new Object[]{"first",new Excel()});value.sort();System.out.println(value.fields.size());System.out.println(value.fields.get(0)[0]);}}
"#),
    ("method_t", r#"import java.util.*;import java.util.stream.*;
class Probe {
 static class Excel {int sort(){return 0;}}
 List<Object[]> fields;
 <T> void sort(){fields=fields.stream().sorted(Comparator.comparing(objects -> ((Excel)objects[1]).sort())).collect(Collectors.toList());}
public static void main(String[]args){Probe value=new Probe();value.fields=Arrays.<Object[]>asList(new Object[]{"second",new Excel()},new Object[]{"first",new Excel()});value.sort();System.out.println(value.fields.size());System.out.println(value.fields.get(0)[0]);}}
"#),
    ("this_field", r#"import java.util.*;import java.util.stream.*;
class Probe {
 static class Excel {int sort(){return 0;}}
 List<Object[]> fields;
 void sort(){this.fields=this.fields.stream().sorted(Comparator.comparing(objects -> ((Excel)objects[1]).sort())).collect(Collectors.toList());}
public static void main(String[]args){Probe value=new Probe();value.fields=Arrays.<Object[]>asList(new Object[]{"second",new Excel()},new Object[]{"first",new Excel()});value.sort();System.out.println(value.fields.size());System.out.println(value.fields.get(0)[0]);}}
"#),
];
