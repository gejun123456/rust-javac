use std::hash::{Hash, Hasher};
use ustr::Ustr;

/// A variable's identity is independent of its spelling in source or a
/// Signature attribute. Unscoped names exist only while parsing a header;
/// registration assigns the declaration key once its descriptor is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TypeVariableKey {
    Unscoped(Ustr),
    /// Local alpha-equivalence comparisons rename both signatures into this
    /// domain; these placeholders never enter invocation substitutions.
    Alpha { index: u16 },
    Class { owner: Ustr, index: u16 },
    Method { owner: Ustr, name: Ustr, descriptor: Ustr, index: u16 },
    Inference { invocation: u64, origin: TypeVariableOrigin },
    Capture { site: Ustr, owner: Ustr, section: u16, index: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TypeVariableOrigin {
    Class { owner: Ustr, index: u16 },
    Method { owner: Ustr, name: Ustr, descriptor: Ustr, index: u16 },
}

// Ty remains the same size as its former Ustr-based representation. The
// structural declaration key and spelling live in the interner; equality and
// hashing never need to read that table.
#[derive(Clone, Copy)]
pub struct TypeVariableId {
    identity: u32,
    spelling: u32,
}

#[derive(Default)]
struct VariableInterner {
    key_slots: std::collections::HashMap<TypeVariableKey, u32>,
    keys: Vec<TypeVariableKey>,
    spelling_slots: std::collections::HashMap<Ustr, u32>,
    spellings: Vec<Ustr>,
}
fn interner() -> &'static std::sync::RwLock<VariableInterner> {
    static INTERNER: std::sync::OnceLock<std::sync::RwLock<VariableInterner>> = std::sync::OnceLock::new();
    INTERNER.get_or_init(|| std::sync::RwLock::new(VariableInterner::default()))
}
const SLOT_MASK: u32 = (1 << 28) - 1;
fn tag(key: TypeVariableKey) -> u32 {
    match key {
        TypeVariableKey::Unscoped(_) => 0, TypeVariableKey::Alpha { .. } => 1,
        TypeVariableKey::Class { .. } => 2, TypeVariableKey::Method { .. } => 3,
        TypeVariableKey::Inference { .. } => 4, TypeVariableKey::Capture { .. } => 5,
    }
}

impl TypeVariableId {
    fn intern(key: TypeVariableKey, source_name: Ustr) -> Self {
        {
            let table = interner().read().unwrap();
            if let (Some(key_slot), Some(spelling)) = (table.key_slots.get(&key), table.spelling_slots.get(&source_name)) {
                return Self { identity: (tag(key) << 28) | *key_slot, spelling: *spelling };
            }
        }
        let mut table = interner().write().unwrap();
        let key_slot = if let Some(slot) = table.key_slots.get(&key) { *slot } else {
            let slot = u32::try_from(table.keys.len()).expect("type variable table exhausted");
            assert!(slot <= SLOT_MASK, "type variable table exhausted");
            table.keys.push(key); table.key_slots.insert(key, slot); slot
        };
        let spelling = if let Some(slot) = table.spelling_slots.get(&source_name) { *slot } else {
            let slot = u32::try_from(table.spellings.len()).expect("type variable spelling table exhausted");
            table.spellings.push(source_name); table.spelling_slots.insert(source_name, slot); slot
        };
        Self { identity: (tag(key) << 28) | key_slot, spelling }
    }
    pub fn unscoped(name: Ustr) -> Self { Self::intern(TypeVariableKey::Unscoped(name), name) }
    pub fn alpha(index: u16, name: Ustr) -> Self { Self::intern(TypeVariableKey::Alpha { index }, name) }
    pub fn class(owner: &str, index: u16, name: Ustr) -> Self {
        Self::intern(TypeVariableKey::Class { owner: Ustr::from(owner), index }, name)
    }
    pub fn method(owner: &str, name: &str, descriptor: &str, index: u16, source_name: Ustr) -> Self {
        Self::intern(TypeVariableKey::Method { owner: Ustr::from(owner), name: Ustr::from(name),
            descriptor: Ustr::from(descriptor), index }, source_name)
    }
    pub fn inference(invocation: u64, origin: TypeVariableOrigin, name: Ustr) -> Self {
        Self::intern(TypeVariableKey::Inference { invocation, origin }, name)
    }
    pub fn capture(site: Ustr, owner: Ustr, section: u16, index: u32, name: Ustr) -> Self {
        Self::intern(TypeVariableKey::Capture { site, owner, section, index }, name)
    }
    pub fn key(self) -> TypeVariableKey { interner().read().unwrap().keys[(self.identity & SLOT_MASK) as usize] }
    pub(crate) fn identity_order(self) -> u32 { self.identity }
    pub fn source_name(self) -> Ustr { interner().read().unwrap().spellings[self.spelling as usize] }
    pub fn as_str(&self) -> &'static str { self.source_name().as_str() }
    pub fn is_unscoped(self) -> bool { self.identity >> 28 == 0 }
    pub fn is_alpha(self) -> bool { self.identity >> 28 == 1 }
    pub fn is_capture(self) -> bool { self.identity >> 28 == 5 }
    pub fn is_inference(self) -> bool { self.identity >> 28 == 4 }
    pub fn is_declaration(self) -> bool { matches!(self.identity >> 28, 2 | 3) }
    pub fn declaration_origin(self) -> Option<TypeVariableOrigin> {
        match self.key() {
            TypeVariableKey::Class { owner, index } => Some(TypeVariableOrigin::Class { owner, index }),
            TypeVariableKey::Method { owner, name, descriptor, index } =>
                Some(TypeVariableOrigin::Method { owner, name, descriptor, index }),
            _ => None,
        }
    }
}
impl PartialEq for TypeVariableId { fn eq(&self, other: &Self) -> bool { self.identity == other.identity } }
impl Eq for TypeVariableId {}
impl Hash for TypeVariableId { fn hash<H: Hasher>(&self, state: &mut H) { self.identity.hash(state); } }
impl std::fmt::Debug for TypeVariableId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("TypeVariableId").field("name", &self.source_name()).field("key", &self.key()).finish()
    }
}
impl std::fmt::Display for TypeVariableId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { formatter.write_str(self.as_str()) }
}
impl From<Ustr> for TypeVariableId { fn from(name: Ustr) -> Self { Self::unscoped(name) } }

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn compact_handles_keep_type_variables_small_on_the_default_stack() {
        assert_eq!(std::mem::size_of::<TypeVariableId>(), std::mem::size_of::<Ustr>());
        println!("TypeVariableId={} Ustr={} Ty={}", std::mem::size_of::<TypeVariableId>(), std::mem::size_of::<Ustr>(), std::mem::size_of::<crate::ty::Ty>());
    }

    #[test]
    fn declaration_keys_survive_header_reconstruction_without_conflating_source_names() {
        let class = TypeVariableId::class("p/Outer", 0, Ustr::from("S"));
        let reconstructed = TypeVariableId::class("p/Outer", 0, Ustr::from("T"));
        let method = TypeVariableId::method("p/Outer", "id", "(Ljava/lang/Object;)Ljava/lang/Object;", 0, Ustr::from("S"));
        let overloaded = TypeVariableId::method("p/Outer", "id", "(Ljava/lang/Number;)Ljava/lang/Number;", 0, Ustr::from("S"));
        let mut substitutions = HashMap::new();
        substitutions.insert(class, "class binding");
        substitutions.insert(method, "method binding");
        assert_eq!(substitutions.get(&reconstructed), Some(&"class binding"));
        assert_eq!(substitutions.get(&method), Some(&"method binding"));
        assert!(!substitutions.contains_key(&overloaded));
        assert_eq!(class.to_string(), "S");
        assert_eq!(reconstructed.to_string(), "T");
        assert_ne!(class, TypeVariableId::alpha(0, Ustr::from("S")));
        assert_eq!(TypeVariableId::alpha(0, Ustr::from("X")), TypeVariableId::alpha(0, Ustr::from("Y")));
    }

    #[test]
    fn separate_invocations_and_capture_sites_keep_distinct_binding_keys() {
        let name = Ustr::from("T");
        let origin = TypeVariableId::method("p/C", "id", "(Ljava/lang/Object;)Ljava/lang/Object;", 0, name)
            .declaration_origin().unwrap();
        let first = TypeVariableId::inference(1, origin, name);
        let second = TypeVariableId::inference(2, origin, name);
        let overload = TypeVariableId::method("p/C", "id", "(Ljava/lang/Number;)Ljava/lang/Number;", 0, name)
            .declaration_origin().unwrap();
        assert_ne!(first, TypeVariableId::inference(1, overload, name));
        let capture = TypeVariableId::capture(Ustr::from("expr7"), Ustr::from("p/C"), 0, 0, name);
        assert_ne!(capture, TypeVariableId::capture(Ustr::from("expr7"), Ustr::from("p/D"), 0, 0, name));
        assert_ne!(capture, TypeVariableId::capture(Ustr::from("expr7"), Ustr::from("p/C"), 1, 0, name));
        assert_ne!(first, second);
        assert_ne!(first, capture);
        assert!(first.is_inference());
        assert!(capture.is_capture());
    }
}
