//! Platform section attributes for kernel declarations.

use proc_macro::TokenStream;
use quote::quote;
use syn::{Attribute, Error, Ident, Item, StaticMutability, parse_macro_input, parse_quote};

/// Place a function or static in the kernel heart.
///
/// `#[heart]` selects executable code for a function and writable data for a
/// static. `#[heart(hot)]` selects the corresponding hot section.
/// `#[heart(readonly)]` requires an immutable static whose type implements
/// `zerocopy::Immutable`. Use a direct dependency named `nekor_platform`
/// for the read-only form.
///
/// Non-naked functions receive `#[inline(never)]` so their callers use the
/// linked body. If only assembly uses a function, export its symbol or name it
/// through an assembly `sym` operand so the compiler emits it. Statics receive
/// `#[used]` to keep their initializers in object files.
///
/// The attribute controls placement. Before a function can run under restricted
/// mappings, its caller must establish that its stack, reachable code, and
/// data are available there.
///
/// # Errors
///
/// Expansion rejects other item kinds, conflicting placement or inline
/// attributes, unknown options, and writable statics marked read-only.
#[proc_macro_attribute]
#[inline]
pub fn heart(arguments: TokenStream, input: TokenStream) -> TokenStream {
    let option = if arguments.is_empty() {
        None
    } else {
        Some(parse_macro_input!(arguments as Ident))
    };

    let item = parse_macro_input!(input as Item);

    match place(item, option.as_ref()) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.into_compile_error().into(),
    }
}

/// Use the same linker input names for every declaration in a placement class.
fn place(item: Item, option: Option<&Ident>) -> syn::Result<proc_macro2::TokenStream> {
    let hot = option.is_some_and(|option| option == "hot");
    let readonly = option.is_some_and(|option| option == "readonly");

    if let Some(option) = option.filter(|_| !hot && !readonly) {
        return Err(Error::new(option.span(), "expected hot or readonly"));
    }

    match item {
        Item::Fn(mut function) if !readonly => {
            reject_placement(&function.attrs)?;

            if let Some(attribute) = function.attrs.iter().find(|attribute| named(attribute, "inline")) {
                return Err(Error::new_spanned(attribute, "heart placement controls inlining"));
            }

            if !function.attrs.iter().any(|attribute| named(attribute, "naked")) {
                function.attrs.push(parse_quote!(#[inline(never)]));
            }

            let section_variable = if hot {
                "KERNEL_HOT_CODE_HEART_SECTION"
            } else {
                "KERNEL_CODE_HEART_SECTION"
            };

            Ok(quote!(#[unsafe(link_section = ::core::env!(#section_variable))] #function))
        },
        Item::Static(mut storage) => {
            reject_placement(&storage.attrs)?;

            if !storage.attrs.iter().any(|attribute| named(attribute, "used")) {
                storage.attrs.push(parse_quote!(#[used]));
            }

            let section_variable = match (hot, readonly, &storage.mutability) {
                (_, true, StaticMutability::Mut(mutability)) => {
                    return Err(Error::new_spanned(
                        mutability,
                        "a read-only heart static cannot be mutable",
                    ));
                },
                (_, true, _) => {
                    let target_type = &storage.ty;
                    let initializer = &storage.expr;

                    storage.expr = parse_quote!({
                        let _: fn(*const #target_type) = {
                            /// Checks that the static's type has no interior mutability.
                            fn require_immutable<StaticType>(_: *const StaticType)
                            where
                                StaticType: ::nekor_platform::reexport::Immutable,
                            {}

                            require_immutable::<_>
                        };

                        #initializer
                    });

                    "KERNEL_DATA_READONLY_HEART_SECTION"
                },
                (true, false, _) => "KERNEL_HOT_DATA_HEART_SECTION",
                (false, false, _) => "KERNEL_DATA_HEART_SECTION",
            };

            Ok(quote!(#[unsafe(link_section = ::core::env!(#section_variable))] #storage))
        },
        item => Err(Error::new_spanned(
            item,
            "heart requires a function or static, and readonly requires a static",
        )),
    }
}

/// Preserve the placement chosen by this attribute.
fn reject_placement(attributes: &[Attribute]) -> syn::Result<()> {
    match attributes.iter().find(|attribute| named(attribute, "link_section")) {
        Some(attribute) => Err(Error::new_spanned(attribute, "heart already selects the link section")),
        None => Ok(()),
    }
}

/// Recognize attributes both directly and inside Rust's unsafe attribute syntax.
fn named(attribute: &Attribute, name: &str) -> bool {
    attribute.path().is_ident(name)
        || (attribute.path().is_ident("unsafe")
            && attribute
                .parse_args::<syn::Meta>()
                .is_ok_and(|meta| meta.path().is_ident(name)))
}
