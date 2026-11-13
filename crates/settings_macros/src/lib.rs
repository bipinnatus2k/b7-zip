//! `settings::keys!` — the settings key-tree DSL.
//!
//! One invocation declares **one group** of settings keys; put each group in
//! its own module (the generated accessor is named `settings`, so a module
//! must not hold two groups). The group's key tree is declared as a struct
//! tree: every level is a struct, every field is a key, and the key path is
//! the field-name chain joined with `.`:
//!
//! ```ignore
//! settings::keys! {
//!     /// 遥测与崩溃上报
//!     pub group telemetry, label = "遥测" {
//!         /// 启用崩溃上报
//!         pub enabled: bool = false,
//!         /// Sentry DSN；留空视为禁用
//!         pub dsn: Option<String> = None,
//!         pub focus_follows_mouse {
//!             pub enabled: bool = false,
//!         }
//!     }
//! }
//! ```
//!
//! This generates:
//!
//! - `pub struct TelemetryKeys` whose fields are zero-sized
//!   [`settings::Key`](../settings/struct.Key.html) handles (subtrees become
//!   nested structs, e.g. `FocusFollowsMouseKeys`),
//! - `pub fn settings() -> &'static TelemetryKeys` — the read/write entry
//!   point (the call site literally spells "settings"),
//! - a module-level static holding the tree,
//! - one `inventory` registration per key: path, value kind, doc-comment
//!   description, group label, aliases, the default (as JSON) and a type
//!   validator the store uses to scrub bad values at load time.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{ToTokens, format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::{Attribute, Expr, Ident, LitStr, Token, Type, Visibility, braced, parse_macro_input};

/// Declares one settings key group. See the crate docs for the DSL.
#[proc_macro]
pub fn keys(input: TokenStream) -> TokenStream {
    let group = parse_macro_input!(input as Group);
    generate(&group).into()
}

struct Group {
    docs: Vec<Attribute>,
    name: Ident,
    label: Option<LitStr>,
    /// Marks the group as application state (not a user preference); the
    /// settings panel skips state groups.
    state: bool,
    items: Vec<Item>,
}

enum Item {
    Key {
        docs: Vec<Attribute>,
        aliases: Vec<LitStr>,
        /// Legal values for a string-backed enum key (`#[variants("a", "b")]`).
        variants: Vec<LitStr>,
        name: Ident,
        // Boxed: `Type`/`Expr` are much larger than the `Sub` payload.
        ty: Box<Type>,
        default: Box<Expr>,
    },
    Sub {
        docs: Vec<Attribute>,
        name: Ident,
        items: Vec<Item>,
    },
}

impl Parse for Group {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let docs = Attribute::parse_outer(input)?;
        let _visibility: Visibility = input.parse()?;
        let keyword: Ident = input.parse()?;
        if keyword != "group" {
            return Err(syn::Error::new(keyword.span(), "expected `group`"));
        }
        let name: Ident = input.parse()?;
        let mut label = None;
        let mut state = false;
        while input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
            if input.peek(syn::token::Brace) {
                break;
            }
            let keyword: Ident = input.parse()?;
            match keyword.to_string().as_str() {
                "label" => {
                    input.parse::<Token![=]>()?;
                    label = Some(input.parse::<LitStr>()?);
                }
                "state" => state = true,
                other => {
                    return Err(syn::Error::new(
                        keyword.span(),
                        format!("expected `label` or `state`, found `{other}`"),
                    ));
                }
            }
        }
        let content;
        braced!(content in input);
        let items = parse_items(&content)?;
        Ok(Group {
            docs,
            name,
            label,
            state,
            items,
        })
    }
}

fn parse_items(input: ParseStream) -> syn::Result<Vec<Item>> {
    let mut items = Vec::new();
    while !input.is_empty() {
        let attrs = Attribute::parse_outer(input)?;
        let _visibility: Visibility = input.parse()?;
        let name: Ident = input.parse()?;
        if input.peek(Token![:]) {
            input.parse::<Token![:]>()?;
            let ty: Type = input.parse()?;
            input.parse::<Token![=]>()?;
            let default: Expr = input.parse()?;
            let (ty, default) = (Box::new(ty), Box::new(default));
            if !input.is_empty() {
                input.parse::<Token![,]>()?;
            }
            let aliases = attrs
                .iter()
                .filter(|attr| attr.path().is_ident("alias"))
                .map(|attr| attr.parse_args::<LitStr>())
                .collect::<syn::Result<Vec<LitStr>>>()?;
            let variants = attrs
                .iter()
                .filter(|attr| attr.path().is_ident("variants"))
                .map(|attr| {
                    attr.parse_args_with(
                        syn::punctuated::Punctuated::<LitStr, Token![,]>::parse_terminated,
                    )
                    .map(|parsed| parsed.into_iter().collect::<Vec<LitStr>>())
                })
                .collect::<syn::Result<Vec<Vec<LitStr>>>>()?
                .into_iter()
                .flatten()
                .collect::<Vec<LitStr>>();
            // `#[alias]`/`#[variants]` are macro-private; re-emitting them
            // would make rustc look for attributes that do not exist.
            let docs = attrs
                .into_iter()
                .filter(|attr| !attr.path().is_ident("alias"))
                .filter(|attr| !attr.path().is_ident("variants"))
                .collect();
            items.push(Item::Key {
                docs,
                aliases,
                variants,
                name,
                ty,
                default,
            });
        } else if input.peek(syn::token::Brace) {
            let content;
            braced!(content in input);
            let sub_items = parse_items(&content)?;
            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
            items.push(Item::Sub {
                docs: attrs,
                name,
                items: sub_items,
            });
        } else {
            return Err(input.error("expected `: Type = default` or `{ subtree }`"));
        }
    }
    Ok(items)
}

fn generate(group: &Group) -> Tokens {
    let group_name = group.name.to_string();
    let label = group
        .label
        .as_ref()
        .map(|label| label.value())
        .unwrap_or_else(|| group_name.clone());
    let struct_ident = format_ident!("{}Keys", pascal_case(&group_name));
    let static_ident = format_ident!("{}_KEYS", group_name.to_ascii_uppercase());

    let level = emit_level(&group.items, &group_name, &group_name, &label, group.state);
    let Level {
        structs: level_structs,
        fields: level_fields,
        inits: level_inits,
        submits: level_submits,
    } = level;
    let docs = &group.docs;

    quote! {
        #level_structs
        #(#docs)*
        #[derive(Debug, Clone, Copy)]
        pub struct #struct_ident {
            #level_fields
        }
        pub fn settings() -> &'static #struct_ident {
            & #static_ident
        }
        static #static_ident: #struct_ident = #struct_ident {
            #level_inits
        };
        #level_submits
    }
}

// The per-level codegen is threaded through four token streams instead of a
// struct to keep the recursion flat: subtree structs are hoisted to module
// scope, key fields/inits nest inline, and every key submits its own
// inventory registration at whatever depth it sits.
struct Level {
    structs: Tokens,
    fields: Tokens,
    inits: Tokens,
    submits: Tokens,
}

fn emit_level(items: &[Item], group: &str, prefix: &str, label: &str, state: bool) -> Level {
    let mut structs = Tokens::new();
    let mut fields = Tokens::new();
    let mut inits = Tokens::new();
    let mut submits = Tokens::new();
    for item in items {
        match item {
            Item::Key {
                docs,
                aliases,
                variants,
                name,
                ty,
                default,
            } => {
                let path = format!("{prefix}.{}", name);
                let kind = kind_tokens(ty);
                let description = doc_text(docs);
                fields.extend(quote! {
                    #(#docs)*
                    pub #name: ::settings::Key<#ty>,
                });
                inits.extend(quote! {
                    #name: ::settings::Key::new(
                        #path,
                        || #default,
                        ::settings::KeyMeta {
                            description: #description,
                            group: #group,
                            label: #label,
                            kind: #kind,
                            aliases: &[#(#aliases),*],
                        },
                    ),
                });
                submits.extend(quote! {
                    ::settings::private::inventory::submit! {
                        ::settings::RegisteredKey {
                            path: #path,
                            kind: #kind,
                            description: #description,
                            group: #group,
                            label: #label,
                            aliases: &[#(#aliases),*],
                            variants: &[#(#variants),*],
                            state: #state,
                            default: || ::settings::private::serde_json::to_value(&{
                                // Anchored to the declared type so bare
                                // defaults like `None` infer correctly.
                                let typed: #ty = #default;
                                typed
                            })
                            .unwrap_or_default(),
                            validate: |value| <#ty as ::settings::KvLeaf>::from_kv(value).is_some(),
                        }
                    }
                });
            }
            Item::Sub { docs, name, items } => {
                let child_struct = format_ident!("{}Keys", pascal_case(&name.to_string()));
                let child_path = format!("{prefix}.{}", name);
                let child = emit_level(items, group, &child_path, label, state);
                let child_structs = child.structs;
                let child_fields = child.fields;
                let child_inits = child.inits;
                let child_submits = child.submits;
                structs.extend(quote! {
                    #child_structs
                    #(#docs)*
                    #[derive(Debug, Clone, Copy)]
                    pub struct #child_struct {
                        #child_fields
                    }
                });
                fields.extend(quote! {
                    #(#docs)*
                    pub #name: #child_struct,
                });
                inits.extend(quote! {
                    #name: #child_struct {
                        #child_inits
                    },
                });
                submits.extend(child_submits);
            }
        }
    }
    Level {
        structs,
        fields,
        inits,
        submits,
    }
}

/// Maps the declared value type to its schema kind. Idents outside the
/// whitelist's built-ins are assumed to be string-backed enums (`Str`); if
/// the type does not implement `KvLeaf` the generated code fails to compile,
/// which is the whitelist's compile-time enforcement.
fn kind_tokens(ty: &Type) -> Tokens {
    let (base, nullable) = kind_of(ty);
    let base = match base {
        KindBase::Bool => quote!(::settings::KvBase::Bool),
        KindBase::Int => quote!(::settings::KvBase::Int),
        KindBase::Float => quote!(::settings::KvBase::Float),
        KindBase::Str => quote!(::settings::KvBase::Str),
        KindBase::StrList => quote!(::settings::KvBase::StrList),
        KindBase::Json => quote!(::settings::KvBase::Json),
    };
    quote!(::settings::KvShape {
        base: #base,
        nullable: #nullable,
    })
}

enum KindBase {
    Bool,
    Int,
    Float,
    Str,
    StrList,
    Json,
}

fn kind_of(ty: &Type) -> (KindBase, bool) {
    let Type::Path(path) = ty else {
        return (KindBase::Str, false);
    };
    if path.qself.is_some() {
        return (KindBase::Str, false);
    }
    let Some(last) = path.path.segments.last() else {
        return (KindBase::Str, false);
    };
    match last.ident.to_string().as_str() {
        "bool" => (KindBase::Bool, false),
        "i64" | "u64" => (KindBase::Int, false),
        "f32" | "f64" => (KindBase::Float, false),
        "String" => (KindBase::Str, false),
        "Vec" => (KindBase::StrList, false),
        "Json" => (KindBase::Json, false),
        "Option" => {
            let syn::PathArguments::AngleBracketed(args) = &last.arguments else {
                return (KindBase::Str, true);
            };
            let Some(syn::GenericArgument::Type(inner)) = args.args.first() else {
                return (KindBase::Str, true);
            };
            let (base, _) = kind_of(inner);
            (base, true)
        }
        _ => (KindBase::Str, false),
    }
}

/// Joins `///` doc comments into the key's schema description.
fn doc_text(attrs: &[Attribute]) -> String {
    let mut lines = Vec::new();
    for attr in attrs {
        let syn::Meta::NameValue(name_value) = &attr.meta else {
            continue;
        };
        if !name_value.path.is_ident("doc") {
            continue;
        }
        let Ok(lit) = syn::parse2::<LitStr>(name_value.value.to_token_stream()) else {
            continue;
        };
        let line = lit.value();
        let trimmed = line.trim_start();
        let trimmed = trimmed.strip_prefix("· ").unwrap_or(trimmed);
        lines.push(trimmed.to_string());
    }
    lines.join("\n")
}

fn pascal_case(name: &str) -> String {
    name.split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}
