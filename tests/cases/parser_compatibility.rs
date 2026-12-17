use rusty_javac::{ast::{JavaSyntaxKind, JavaSyntaxNode}, parser::Parser};

fn parses(source: &str) -> JavaSyntaxNode {
    let parsed = Parser::parse(source);
    assert!(parsed.errors.is_empty(), "{:#?}\n{source}", parsed.errors);
    JavaSyntaxNode::new_root(parsed.green_node)
}

#[test]
fn block_comments_do_not_swallow_declarations() {
    let root = parses("/** first */ class A { /** field */ int x; /** method */ void f() {} } /** next */ class B {}");
    assert_eq!(root.descendants().filter(|n| n.kind() == JavaSyntaxKind::ClassDecl).count(), 2);
    assert_eq!(root.descendants().filter(|n| n.kind() == JavaSyntaxKind::MethodDecl).count(), 1);
    assert_eq!(root.descendants().filter(|n| n.kind() == JavaSyntaxKind::FieldDecl).count(), 1);
}

#[test]
fn annotation_values_and_defaults() {
    parses("@A(value = {\"a\", \"b\",}, nested = @B(type = String[].class)) class C { @A({}) void f() {} } @interface A { String[] value() default {}; }");
    parses("@A({,}) class C { @A({0,}) void f(){} } @interface A {int[] value();}");
    for source in ["@A({,0}) class C{}", "@A({0,,1}) class C{}"] {
        assert!(!Parser::parse(source).errors.is_empty(), "accepted malformed annotation array: {source}");
    }
}

#[test]
fn class_literals_include_primitives_void_arrays_and_qualified_names() {
    for literal in ["String.class", "java.lang.String.class", "int.class", "void.class", "int[][].class", "String[].class"] {
        parses(&format!("class C {{ Object f() {{ return {literal}; }} }}"));
    }
}

#[test]
fn nested_generics_preserve_shift_operators() {
    let source = "class C { Map<String,List<Integer>> values; int mask = 16 >> 2; public <T extends Object & Comparable<T>> T f(T x) { final T y = x; return y; } }";
    let root = parses(source);
    assert_eq!(root.text().to_string(), source);
    assert!(root.descendants_with_tokens().filter_map(|n| n.into_token()).any(|t| t.kind() == JavaSyntaxKind::GtGt));
}

#[test]
fn array_initializers_method_references_and_enum_trailing_comma() {
    parses("class C { String[] names = {\"a\", \"b\",}; void f() { final int[] a = {1,2}; Object fn = C::f; } } enum E { A, B, }");
}

#[test]
fn malformed_members_do_not_loop_and_trailing_garbage_is_rejected() {
    for source in ["class C { ) }", "class C { Object x = (int) -> 1; }", "class C {} garbage", "class C { @A(value = {\"a\",) void f() {} }"] {
        assert!(!Parser::parse(source).errors.is_empty(), "accepted malformed source: {source}");
    }
}

#[test]
fn contextual_keywords_are_identifiers_except_in_type_declarations() {
    parses("class C { int var; int yield; void yield() {} void f() { int yield = 1; yield++; this.yield(); } }");
    for word in ["var", "yield", "record", "sealed", "permits"] {
        let parsed = Parser::parse(&format!("class {word} {{}}"));
        assert!(!parsed.errors.is_empty(), "restricted type name was accepted: {word}");
    }
}

#[test]
fn text_blocks_close_at_first_unescaped_triple_quote_and_preserve_following_tokens() {
    let source = "class Blocks {String a=\"\"\"\r\n\\\"\"\" inside\r\n\"\"\"; String b=\"\"\"\nsecond\n\"\"\"; int x;}";
    let root = parses(source);
    assert_eq!(root.descendants().filter(|node| node.kind() == JavaSyntaxKind::FieldDecl).count(), 3);
    let blocks: Vec<_> = rusty_javac::lexer::Lexer::new(source).filter(|token| token.kind == JavaSyntaxKind::TextBlockLiteral).collect();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].text, "\"\"\"\r\n\\\"\"\" inside\r\n\"\"\"");
    assert_eq!(blocks[1].text, "\"\"\"\nsecond\n\"\"\"");
}

#[test]
fn annotated_final_local_decls_ternary_for_inits_and_lone_surrogate_chars_parse() {
    parses(
        r#"
class C {
    boolean f(int start, boolean cond, char c) {
        @SuppressWarnings("unchecked")
        final java.util.List<String> items = null;
        for (int i = start < 0 ? 0 : start; i < 10; i++) {
            if (cond) break;
        }
        return c >= '\uD800' && c <= '\uDFFF';
    }
}
"#,
    );
}
