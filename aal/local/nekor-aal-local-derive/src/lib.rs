//! Derive a linked template object and its type-oriented LOCAL accessor.

use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Error, Ident, parse_macro_input};

/// Declare a processor-local struct using `#[local(constructor = new)]`.
///
/// Add `heart` to the attribute to select the platform's heart-local input
/// section. The constructor must be callable in a static initializer.
///
/// # Errors
///
/// The derive rejects generic declarations, enums, unions and invalid
/// attributes. The generated checks require nonzero size, no drop glue,
/// neither `Send` nor `Sync`, and `Template` on every field.
#[proc_macro_derive(Local, attributes(local))]
#[inline]
pub fn local(input: TokenStream) -> TokenStream {
    let declaration = parse_macro_input!(input as DeriveInput);

    match expand(declaration) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.into_compile_error().into(),
    }
}

/// Bind the accessor to the static declared in the same private scope.
fn expand(declaration: DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let DeriveInput {
        ident: target_type_name,
        attrs: declaration_attributes,
        generics,
        data,
        ..
    } = declaration;

    let template_fields = match data {
        Data::Struct(structure) if generics.params.is_empty() => structure.fields,
        Data::Struct(_) => {
            return Err(Error::new_spanned(
                generics,
                "a LOCAL type cannot have generic parameters",
            ));
        },
        _ => return Err(Error::new(target_type_name.span(), "Local requires a struct")),
    };

    let mut constructor_name = None;
    let mut is_heart = false;

    for attribute in declaration_attributes
        .iter()
        .filter(|attribute| attribute.path().is_ident("local"))
    {
        attribute.parse_nested_meta(|option| {
            if option.path.is_ident("constructor") {
                if constructor_name.is_some() {
                    return Err(option.error("duplicate LOCAL constructor"));
                }

                constructor_name = Some(option.value()?.parse::<Ident>()?);
            } else if option.path.is_ident("heart") {
                if is_heart {
                    return Err(option.error("duplicate LOCAL heart placement"));
                }

                is_heart = true;
            } else {
                return Err(option.error("expected constructor = name or heart"));
            }

            Ok(())
        })?;
    }

    let constructor_name =
        constructor_name.ok_or_else(|| Error::new(target_type_name.span(), "expected #[local(constructor = new)]"))?;

    for field in &template_fields {
        if let Some(attribute) = field.attrs.iter().find(|attribute| attribute.path().is_ident("local")) {
            return Err(Error::new_spanned(attribute, "apply the local attribute to the struct"));
        }
    }

    let template_section_variable = if is_heart {
        "KERNEL_LOCAL_HEART_SECTION"
    } else {
        "KERNEL_LOCAL_SECTION"
    };
    let template_symbol = format_ident!("__NEKOR_LOCAL_{}", target_type_name);
    let template_field_members = template_fields.members();

    // NOTE: Infer the witness for each bound separately. The unconditional implementation
    // supplies the unit witness. A type that satisfies the forbidden bound also has the byte
    // witness, so the compiler rejects the ambiguous method reference. The expected function
    // type fixes the checked type outside the scope of the helper trait.
    let affinity_checks = [quote!(::core::marker::Send), quote!(::core::marker::Sync)].map(|forbidden_trait| {
        quote! {
            let _: fn(*const #target_type_name) = {
                /// Trait selection is ambiguous when the LOCAL type implements the forbidden trait.
                trait AffinityWitness<Witness> {
                    /// Gives inference a method to resolve through the witness.
                    fn check(_: *const Self) {}
                }

                impl<TargetType> AffinityWitness<()> for TargetType {}
                impl<TargetType> AffinityWitness<::core::primitive::u8> for TargetType
                where
                    TargetType: #forbidden_trait,
                {}

                <_ as AffinityWitness::<_>>::check
            };
        }
    });

    Ok(quote! {
        /// Scopes the template symbol and the compile-time checks for its declaration.
        const _: () = {
            ::core::assert!(
                ::core::mem::size_of::<#target_type_name>() != 0,
                "a LOCAL object must occupy storage",
            );
            ::core::assert!(
                !::core::mem::needs_drop::<#target_type_name>(),
                "a LOCAL object must not require drop",
            );
            #(#affinity_checks)*

            /// Type-checks the actual field types without constructing a template value.
            fn check_template_fields(template_object: &#target_type_name) {
                /// Checks the field's duplication contract without borrowing its value.
                fn require_template_field<FieldType>(_: *const FieldType)
                where
                    FieldType: ::nekor_aal_local::template::Template,
                {}

                #(require_template_field::<_>(&raw const template_object.#template_field_members);)*
            }

            let _ = check_template_fields;

            /// Source object copied by the loader after relocation.
            ///
            /// `static mut` permits processor-affine types. The accessor uses this
            /// symbol to find the corresponding object in the installed copy.
            #[used]
            #[allow(non_upper_case_globals)]
            #[unsafe(link_section = ::core::env!(#template_section_variable))]
            static mut #template_symbol: #target_type_name = <#target_type_name>::#constructor_name();

            // SAFETY:
            //
            // * The checks above establish the structural requirements for the template object.
            // * The accessor projects this exact object into the installed processor-local copy.
            unsafe impl ::nekor_aal_local::local::Local for #target_type_name {
                /// Borrows the object at the template symbol's offset in the current processor's copy.
                #[inline]
                fn local() -> &'static Self {
                    // SAFETY:
                    //
                    // * Ordinary entry must establish the initialized permanent copy before access.
                    // * Projection preserves the offset and alignment of this declaration.
                    unsafe {
                        <*const Self>::as_ref_unchecked(
                            ::nekor_aal_local::__nekor_local_address!(#template_symbol, Self)
                        )
                    }
                }
            }
        };
    })
}
