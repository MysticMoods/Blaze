//! `blaze.h` and the library must declare the same functions: one the header
//! promises but the library lacks fails only when a C program links against
//! it, and one the library exports but the header omits cannot be called.

fn names(text: &str, after: &str) -> std::collections::BTreeSet<String> {
    text.match_indices(after)
        .filter_map(|(at, found)| {
            let rest = &text[at + found.len()..];
            let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            (name.starts_with("blaze_") && rest[name.len()..].starts_with('(')).then_some(name)
        })
        .collect()
}

#[test]
fn the_header_and_the_library_declare_the_same_functions() {
    let header = include_str!("../include/blaze.h");
    let library = include_str!("../src/lib.rs");
    // In the header: a name directly before `(`, outside typedefs of function
    // pointers, which are written `(*name)`.
    let declared = names(header, " ").into_iter().chain(names(header, "*")).collect::<std::collections::BTreeSet<_>>();
    let exported = names(library, "extern \"C\" fn ");
    assert!(exported.len() >= 40, "found only {:?}", exported);
    assert_eq!(declared, exported);
}
