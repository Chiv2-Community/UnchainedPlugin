//! Build-time native documentation shared by all Rustdoc/LSP clients.

pub mod cpp;
pub mod signature;

use anyhow::{Context, Result};
use proc_macro2::{Span, TokenTree};
use quote::ToTokens;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use syn::{spanned::Spanned, Attribute, Item};
use url::Url;

pub const CONFIGURATION_NOTE: &str =
    "Configure local source paths in .cargo/config.local.toml to view the implementation inline";

pub const NO_CPP_SOURCES: &str = "No cpp sources available";

const ARGON: &str = "https://github.com/Chiv2-Community/ArgonSDK/blob/main";

const UE: &str = "https://github.com/EpicGames/UnrealEngine/blob/4.25-plus";

#[derive(Clone)]

struct Source {
    url: String,
    local: Option<(PathBuf, PathBuf)>,
}

struct NativeType {
    name: String,
    label: &'static str,
    notes: String,
    source: Option<Source>,
}

struct Binding {
    target: String,
    overload: Option<String>,
    rpc_implementation: Option<String>,
    resolver: String,
    descriptor: Option<String>,
    notes: String,
    source: Option<Source>,
    link: String,
    signature: String,
    parameter_types: Option<signature::BindingSignature>,
}

struct Detour {
    name: String,
    notes: String,
    link: String,
    declaration: String,
}

fn attr<'a>(attrs: &'a [Attribute], name: &str) -> Option<&'a Attribute> {
    attrs
        .iter()
        .find(|attr| attr.path().segments.last().is_some_and(|part| part.ident == name))
}

fn notes(attrs: &[Attribute]) -> String {
    attrs
        .iter()
        .filter_map(|attr| {
            if !attr.path().is_ident("doc") {
                return None;
            }

            let syn::Meta::NameValue(value) = &attr.meta else {
                return None;
            };

            let syn::Expr::Lit(value) = &value.value else {
                return None;
            };

            let syn::Lit::Str(value) = &value.lit else {
                return None;
            };

            let value = value.value();

            Some(value.strip_prefix(' ').unwrap_or(&value).to_owned())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn text(source: &str, span: Span) -> &str {
    let offset = |position: proc_macro2::LineColumn| {
        let mut lines = source.split_inclusive('\n');

        let preceding = lines
            .by_ref()
            .take(position.line.saturating_sub(1))
            .map(str::len)
            .sum::<usize>();

        let line = lines.next().unwrap_or("");

        preceding
            + line
                .char_indices()
                .nth(position.column)
                .map_or(line.len(), |(byte, _)| byte)
    };

    &source[offset(span.start())..offset(span.end())]
}

fn file_link(path: &Path, line: usize) -> Result<String> {
    let url = Url::from_file_path(path).map_err(|_| anyhow::anyhow!("Invalid source path: {}", path.display()))?;

    Ok(format!("{url}#L{line}"))
}

fn linked(name: &str, url: &str) -> String {
    format!("[`{name}`]({url})")
}

fn block(language: &str, code: &str) -> String {
    let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);

    let fence = "`".repeat(3.max(longest + 1));

    format!("{fence}{language}\n{code}\n{fence}")
}

fn preview(code: &str) -> String {
    let code = code.split_whitespace().collect::<Vec<_>>().join(" ");

    if code.chars().count() <= 80 {
        code
    } else {
        code.chars().take(79).chain(['…']).collect()
    }
}

fn configured_root(manifest: &Path, name: &str, default: &str, local: &toml::Value) -> Result<String> {
    let entry = local.get("env").and_then(|env| env.get(name));

    let value = entry.and_then(|value| value.as_str().or_else(|| value.get("value")?.as_str()));

    let force = entry
        .and_then(|value| value.get("force"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false);

    let environment = std::env::var(name).ok();

    // Cargo injects the checked-in defaults into the build-script environment.
    let selected = if force {
        value.or(environment.as_deref()).unwrap_or(default)
    } else {
        environment
            .as_deref()
            .filter(|value| *value != default)
            .or(value)
            .unwrap_or(default)
    };

    if selected.starts_with("http://") || selected.starts_with("https://") || selected.starts_with("file://") {
        return Ok(selected.to_owned());
    }

    let path = PathBuf::from(selected);

    let relative = entry
        .and_then(|value| value.get("relative"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false);

    let path = if relative { manifest.join(path) } else { path };

    anyhow::ensure!(path.is_absolute(), "{name} must be an absolute path or URL");

    Ok(Url::from_directory_path(path)
        .map_err(|_| anyhow::anyhow!("Invalid {name}"))?
        .to_string())
}

fn native_source(source: &str, roots: &BTreeMap<&str, String>) -> Result<Option<Source>> {
    let Some(url) = source
        .lines()
        .take_while(|line| line.starts_with("//!"))
        .find_map(|line| {
            line.strip_prefix("//! Native source: <")?
                .split_once('>')
                .map(|pair| pair.0)
        })
    else {
        return Ok(None);
    };

    let parsed = Url::parse(url)?;

    let parts = parsed
        .path_segments()
        .map(|parts| parts.collect::<Vec<_>>())
        .unwrap_or_default();

    let key = match parts.as_slice() {
        ["Chiv2-Community", "ArgonSDK", "blob" | "tree", _, ..] => "ARGON_SDK_SOURCE_LOCATION",
        ["EpicGames", "UnrealEngine", "blob" | "tree", _, ..] => "UE_SOURCE_LOCATION",
        _ => {
            return Ok(Some(Source {
                url: url.to_owned(),
                local: None,
            }))
        }
    };

    if parsed.host_str() != Some("github.com") {
        return Ok(Some(Source {
            url: url.to_owned(),
            local: None,
        }));
    }

    let relative = parts[4..].join("/");

    let root = &roots[key];

    if root.starts_with("file://") {
        let root = Url::parse(root)?
            .to_file_path()
            .map_err(|_| anyhow::anyhow!("Invalid local source root"))?;

        let header = PathBuf::from(relative);

        let url = file_link(&root.join(&header), 1)?;

        Ok(Some(Source {
            url,
            local: Some((root, header)),
        }))
    } else {
        Ok(Some(Source {
            url: format!("{}/{}", root.trim_end_matches('/'), relative),
            local: None,
        }))
    }
}

fn rust_files(directory: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;

        if entry.file_type()?.is_dir() {
            rust_files(&entry.path(), files)?;
        } else if entry.path().extension().is_some_and(|extension| extension == "rs") {
            files.push(entry.path());
        }
    }

    Ok(())
}

fn native_target(path: &syn::Path) -> String {
    path.segments
        .iter()
        .skip(path.segments.len().saturating_sub(2))
        .map(|part| part.ident.to_string())
        .collect::<Vec<_>>()
        .join("::")
}

fn binding_resolver(attribute: &Attribute) -> syn::Result<(syn::Path, Option<syn::Expr>)> {
    attribute.parse_args_with(|input: syn::parse::ParseStream| {
        let path = input.parse()?;

        let descriptor = if input.is_empty() {
            None
        } else {
            input.parse::<syn::Token![,]>()?;

            Some(input.parse()?)
        };

        Ok((path, descriptor))
    })
}

fn with_validation(rpc: &Attribute) -> syn::Result<bool> {
    let mut validated = false;
    if matches!(rpc.meta, syn::Meta::List(_)) {
        rpc.parse_nested_meta(|meta| {
            if !meta.path.is_ident("with_validation") {
                return Err(meta.error("expected with_validation"));
            }
            validated = meta.value()?.parse::<syn::LitBool>()?.value;
            Ok(())
        })?;
    }
    Ok(validated)
}

fn native_signatures(method: &syn::ImplItemFn, source: &str, rpc: Option<bool>) -> Vec<(String, String)> {
    let sig = &method.sig;
    let span = if matches!(method.vis, syn::Visibility::Inherited) {
        sig.span()
    } else {
        method.vis.span().join(sig.span()).unwrap_or(sig.span())
    };
    let declaration = text(source, span);
    let name = &sig.ident;
    let Some(validated) = rpc else {
        return vec![(name.to_string(), format!("{declaration};"))];
    };

    // Replace only the identifier in the authored signature; the instance pointer and arguments
    // belong to the native method, not the reflected exec wrapper.
    let end = name.span().byte_range().end - span.byte_range().start;
    let (prefix, rest) = declaration.split_at(end);
    let mut signatures = vec![
        (name.to_string(), format!("{declaration};")),
        (
            format!("{name}_Implementation"),
            format!("{prefix}_Implementation{rest};"),
        ),
    ];
    if validated {
        let args_end = sig.paren_token.span.close().byte_range().end - name.span().byte_range().end;
        let args = &rest[..args_end];
        signatures.push((format!("{name}_Validate"), format!("{prefix}_Validate{args} -> bool;")));
    }
    let exec = format!("exec{name}");
    let vm_signature = format!("unsafe fn {exec}(context: *mut ::core::ffi::c_void, frame: *mut ::core::ffi::c_void, result: *mut ::core::ffi::c_void);");
    signatures.push((exec, vm_signature));
    signatures
}

struct RpcPipeline {
    owner: String,
    members: Vec<String>, // Sender, optional validator, implementation, exec thunk.
    source: Option<Source>,
    notes: String,
}

fn atx_heading(line: &str) -> Option<(&str, &str)> {
    let heading = line.trim_start_matches(' ');
    if line.len() - heading.len() > 3 {
        return None;
    }
    let (marker, title) = heading.split_at(heading.bytes().take_while(|&b| b == b'#').count());
    if !(1..=6).contains(&marker.len()) || !title.starts_with([' ', '\t']) {
        return None;
    }
    let title = title.trim();
    let before_hashes = title.trim_end_matches('#');
    let title = if before_hashes.ends_with([' ', '\t']) {
        before_hashes.trim_end()
    } else {
        title
    };
    Some((marker, title))
}

impl RpcPipeline {
    fn render(&self, sources: &mut cpp::SourceIndex, watches: &mut BTreeSet<PathBuf>) -> Result<String> {
        let sender = &self.members[0];
        let mut docs = format!("{}::{sender} RPC Pipeline", self.owner);
        let mut sections = vec![("##", Vec::new()); self.members.len()];
        let mut section = 0;
        let mut fence = None;
        for line in self.notes.lines() {
            let trimmed = line.trim_start();
            let delimiter = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'));
            if let Some(c) = delimiter {
                let length = trimmed.chars().take_while(|&ch| ch == c).count();
                if fence
                    .is_some_and(|(marker, size)| marker == c && length >= size && trimmed[length..].trim().is_empty())
                {
                    fence = None;
                } else if fence.is_none() && length >= 3 {
                    fence = Some((c, length));
                }
            }
            if fence.is_none() {
                if let Some((marker, title)) = atx_heading(line) {
                    if let Some(index) = self.members.iter().position(|member| member == title) {
                        section = index;
                        sections[index].0 = marker;
                        continue;
                    }
                }
            }
            sections[section].1.push(line);
        }
        let mut missing = Vec::new();
        for (member, (marker, notes)) in self.members.iter().zip(sections) {
            let target = format!("{}::{member}", self.owner);
            let source = self.source.as_ref();
            let original = native_implementation(source, &target, false, watches, sources, None).or_else(|| {
                let (root, header) = source?.local.as_ref()?;
                sources.reflected_declaration(root, header, &target).ok().flatten()
            });
            let url = if let Some(original) = &original {
                Some(file_link(&original.path, original.line)?)
            } else {
                missing.push(format!("`{member}`"));
                source
                    .filter(|s| {
                        member == sender
                            && s.local
                                .as_ref()
                                .is_none_or(|(root, header)| root.join(header).is_file())
                    })
                    .map(|s| s.url.clone())
            };
            let heading = url.map_or_else(|| target.clone(), |url| linked(&target, &url));
            docs.push_str(&format!("\n\n{marker} {heading}"));
            let notes = notes.join("\n");
            if !notes.trim().is_empty() {
                docs.push_str(&format!("\n\n{}", notes.trim()));
            }
            if let Some(original) = original {
                docs.push_str(&format!("\n\n{}", block("cpp", &original.code)));
            }
            // Markdown collapses empty lines; keep one visible spacer below the rule.
            docs.push_str("\n\n---\n\n&nbsp;");
        }
        if !missing.is_empty() {
            docs.push_str("\n\n");
            if self.source.as_ref().is_some_and(|s| s.local.is_none()) {
                docs.push_str(CONFIGURATION_NOTE);
            } else if missing.len() == self.members.len() {
                docs.push_str(NO_CPP_SOURCES);
            } else {
                docs.push_str(&format!("No C++ source available for {}.", missing.join(", ")));
            }
        }
        Ok(docs)
    }
}

fn native_implementation(
    source: Option<&Source>,
    target: &str,
    class: bool,
    watches: &mut BTreeSet<PathBuf>,
    sources: &mut cpp::SourceIndex,
    parameter_types: Option<&signature::BindingSignature>,
) -> Option<cpp::Implementation> {
    let (root, header) = source?.local.as_ref()?;

    watches.insert(root.join(header));

    if !class {
        watches.insert(cpp::module_directory(&root.join(header), root));
    }

    if class {
        sources.find_class(root, header, target).ok().flatten()
    } else {
        sources
            .find_implementation_for_binding(root, header, target, parameter_types)
            .ok()
            .flatten()
    }
}

fn append_native(
    docs: &mut String,
    implementation: Option<&cpp::Implementation>,
    source: Option<&Source>,
    title: &str,
    name: &str,
) -> Result<()> {
    docs.push_str("\n\n");

    if let Some(implementation) = implementation {
        docs.push_str(&format!(
            "{title}: {}\n\n{}",
            linked(name, &file_link(&implementation.path, implementation.line)?),
            block("cpp", &implementation.code)
        ));
    } else if source.is_some_and(|source| source.local.is_none()) {
        docs.push_str(CONFIGURATION_NOTE);
    } else {
        docs.push_str(NO_CPP_SOURCES);
    }

    Ok(())
}

fn write_document(directory: &Path, key: &str, docs: &str, written: &mut BTreeSet<String>) -> Result<()> {
    anyhow::ensure!(
        written.insert(key.to_owned()),
        "Duplicate native documentation key: {key}"
    );

    let path = directory.join(format!("{key}.md"));

    if fs::read_to_string(&path).ok().as_deref() != Some(docs) {
        fs::write(path, docs)?;
    }

    Ok(())
}

/// Generate standard Rustdoc includes before the consumer's macros expand.
pub fn generate(source_dirs: &[PathBuf], workspace: &Path, output: &Path) -> Result<()> {
    let local_path = workspace.join(".cargo/config.local.toml");

    let local: toml::Value = if local_path.exists() {
        fs::read_to_string(&local_path)?
            .parse()
            .context("Invalid .cargo/config.local.toml")?
    } else {
        toml::Value::Table(Default::default())
    };

    let roots = BTreeMap::from([
        (
            "ARGON_SDK_SOURCE_LOCATION",
            configured_root(workspace, "ARGON_SDK_SOURCE_LOCATION", ARGON, &local)?,
        ),
        (
            "UE_SOURCE_LOCATION",
            configured_root(workspace, "UE_SOURCE_LOCATION", UE, &local)?,
        ),
    ]);

    let mut watches = BTreeSet::from([workspace.join(".cargo")]);
    let mut files = Vec::new();
    for directory in source_dirs {
        watches.insert(directory.clone());
        rust_files(directory, &mut files)?;
    }

    let mut types = Vec::new();

    let mut bindings = Vec::new();
    let mut pipelines = Vec::new();

    let mut detours: BTreeMap<String, Vec<Detour>> = BTreeMap::new();

    let mut resolvers = BTreeMap::new();

    let mut sources = cpp::SourceIndex::new();

    for path in files {
        let source = fs::read_to_string(&path)?;

        let file = syn::parse_file(&source).with_context(|| format!("Cannot parse {}", path.display()))?;

        let file_source = native_source(&source, &roots)?;

        for item in file.items {
            let native_type = match &item {
                Item::Struct(item) => Some((&item.ident, &item.attrs, "class")),
                Item::Enum(item) => Some((&item.ident, &item.attrs, "enum")),
                Item::Union(item) => Some((&item.ident, &item.attrs, "union")),
                Item::Type(item) => Some((&item.ident, &item.attrs, "type")),
                _ => None,
            };

            if let Some((name, attrs, label)) = native_type {
                if attr(attrs, "runtime_bindings").is_some() {
                    let documentation = notes(attrs);

                    let item_source = documentation
                        .lines()
                        .filter(|line| line.starts_with("Native source: <"))
                        .map(|line| format!("//! {line}"))
                        .collect::<Vec<_>>()
                        .join("\n");

                    types.push(NativeType {
                        name: name.to_string(),
                        label,
                        notes: documentation
                            .lines()
                            .filter(|line| !line.starts_with("Native source: <"))
                            .collect::<Vec<_>>()
                            .join("\n"),
                        source: native_source(&item_source, &roots)?.or_else(|| file_source.clone()),
                    });
                }
            }

            match item {
                Item::Macro(item)
                    if item.mac.path.segments.last().is_some_and(|part| {
                        matches!(
                            part.ident.to_string().as_str(),
                            "define_pattern_resolver" | "define_custom_resolver" | "define_offset_resolver"
                        )
                    }) =>
                {
                    let mut identifiers = item.mac.tokens.clone().into_iter().filter_map(|token| match token {
                        TokenTree::Ident(name) => Some(name.to_string()),
                        _ => None,
                    });

                    if let Some(name) = identifiers.next() {
                        anyhow::ensure!(
                            resolvers
                                .insert(
                                    name.clone(),
                                    (
                                        file_link(&path, item.mac.span().start().line)?,
                                        preview(text(&source, item.span()))
                                    )
                                )
                                .is_none(),
                            "Duplicate resolver: {name}"
                        );
                    }
                }

                Item::Impl(item) => {
                    let owner = item.self_ty.to_token_stream().to_string().replace(' ', "");

                    let runtime_owner = attr(&item.attrs, "kismet_runtime_bindings")
                        .map(|attribute| {
                            attribute.parse_args_with(|input: syn::parse::ParseStream| {
                                let owner = input.parse::<syn::LitStr>()?;
                                if !input.is_empty() {
                                    input.parse::<syn::Token![,]>()?;
                                    input.parse::<syn::Path>()?;
                                }
                                Ok(owner)
                            })
                        })
                        .transpose()?;

                    let method_owner = match item.self_ty.as_ref() {
                        syn::Type::Path(path) => path.path.segments.last().unwrap().ident.to_string(),
                        _ => owner.clone(),
                    };

                    for method in item.items {
                        let syn::ImplItem::Fn(method) = method else {
                            continue;
                        };

                        if runtime_owner.is_some() && attr(&method.attrs, "dummy").is_some() {
                            continue;
                        }

                        let binding = attr(&method.attrs, "bind_resolved_func");

                        if binding.is_none() && runtime_owner.is_none() {
                            continue;
                        }
                        let rpc = runtime_owner
                            .as_ref()
                            .and_then(|_| attr(&method.attrs, "kismet_rpc"))
                            .map(with_validation)
                            .transpose()?;
                        let signatures = native_signatures(&method, &source, rpc);
                        if let Some(validated) = rpc {
                            let name = method.sig.ident.to_string();
                            let mut members = vec![name.clone()];
                            if validated {
                                members.push(format!("{name}_Validate"));
                            }
                            members.push(format!("{name}_Implementation"));
                            members.push(format!("exec{name}"));
                            pipelines.push(RpcPipeline {
                                owner: method_owner.clone(),
                                members,
                                source: file_source.clone(),
                                notes: notes(&method.attrs),
                            });
                        }
                        for (name, signature) in signatures {
                            let documentation = notes(&method.attrs);
                            let binding = binding.filter(|_| method.sig.ident == name);
                            let (resolver_name, descriptor) = if let Some(binding) = binding {
                                let (resolver, descriptor) = binding_resolver(binding)?;

                                if let Some(descriptor) = descriptor {
                                    (
                                        format!("{method_owner}__{name}"),
                                        Some(format!(
                                            "{}, {}",
                                            resolver.to_token_stream(),
                                            descriptor.to_token_stream(),
                                        )),
                                    )
                                } else {
                                    (resolver.segments.last().unwrap().ident.to_string(), None)
                                }
                            } else {
                                (format!("{method_owner}__{name}"), None)
                            };

                            if let Some(reflected_path) = runtime_owner.as_ref().filter(|_| binding.is_none()) {
                                resolvers.insert(
                                    resolver_name.clone(),
                                    (
                                        file_link(&path, method.sig.ident.span().start().line)?,
                                        format!(
                                            "Reflection native body: {}::{}",
                                            reflected_path.value(),
                                            method.sig.ident
                                        ),
                                    ),
                                );
                            }

                            let native_owner = resolver_name
                                .strip_suffix(&format!("__{name}"))
                                .unwrap_or(&method_owner);

                            let parameter_types = signature::BindingSignature::from_rust(&method.sig, native_owner);

                            bindings.push(Binding {
                                target: format!("{native_owner}::{name}"),
                                overload: documentation
                                    .lines()
                                    .find_map(|line| line.strip_prefix("Native overload: "))
                                    .map(|selector| selector.trim().trim_matches('`').to_owned()),
                                rpc_implementation: documentation
                                    .lines()
                                    .find_map(|line| line.strip_prefix("Native RPC implementation: "))
                                    .map(|target| target.trim().trim_matches('`').to_owned()),
                                resolver: resolver_name,
                                descriptor,
                                notes: documentation
                                    .lines()
                                    .filter(|line| !line.starts_with("Native RPC implementation: "))
                                    .collect::<Vec<_>>()
                                    .join("\n"),
                                source: file_source.clone(),
                                link: file_link(&path, method.sig.ident.span().start().line)?,
                                signature,
                                parameter_types,
                            });
                        }
                    }
                }

                Item::Fn(item) => {
                    if let Some(attribute) = attr(&item.attrs, "bind_func_detour") {
                        use syn::parse::Parser;

                        let args = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated
                            .parse2(attribute.meta.require_list()?.tokens.clone())?;

                        let Some(syn::Expr::Path(target)) = args.first() else {
                            continue;
                        };

                        detours.entry(native_target(&target.path)).or_default().push(Detour {
                            name: item.sig.ident.to_string(),
                            notes: notes(&item.attrs),
                            link: file_link(&path, item.sig.ident.span().start().line)?,
                            declaration: text(&source, item.span()).to_owned(),
                        });
                    }
                }

                _ => {}
            }
        }
    }

    for binding in &bindings {
        if let Some((root, header)) = binding.source.as_ref().and_then(|source| source.local.as_ref()) {
            // Unavailable roots/headers retain the usual unavailable-source footer.
            let _ = sources.plan_implementation(root, header, &binding.target);

            if let Some(target) = &binding.rpc_implementation {
                let _ = sources.plan_implementation(root, header, target);
            }
        }
    }

    for pipeline in &pipelines {
        if let Some((root, header)) = pipeline.source.as_ref().and_then(|s| s.local.as_ref()) {
            for member in &pipeline.members {
                let _ = sources.plan_implementation(root, header, &format!("{}::{member}", pipeline.owner));
            }
        }
    }
    let mut rpc_docs = BTreeMap::new();
    for pipeline in pipelines {
        let docs = pipeline.render(&mut sources, &mut watches)?;
        for member in pipeline.members {
            rpc_docs.insert(format!("{}::{member}", pipeline.owner), docs.clone());
        }
    }

    let directory = output.join("native-docs");

    fs::create_dir_all(&directory)?;

    let mut written = BTreeSet::new();

    for native in types {
        let mut docs = native.notes;

        let implementation = native_implementation(
            native.source.as_ref(),
            &native.name,
            true,
            &mut watches,
            &mut sources,
            None,
        );

        append_native(
            &mut docs,
            implementation.as_ref(),
            native.source.as_ref(),
            &format!("Native {} definition", native.label),
            &native.name,
        )?;

        write_document(
            &directory,
            &format!("type-{}", native.name),
            docs.trim_start(),
            &mut written,
        )?;
    }

    for binding in bindings {
        let source_link = binding
            .source
            .as_ref()
            .map(|source| source.url.as_str())
            .unwrap_or(&binding.link);

        let resolver = resolvers.get(&binding.resolver);

        let resolution = if let Some(descriptor) = &binding.descriptor {
            format!("{} (explicit descriptor)", linked(descriptor, &binding.link))
        } else if let Some((link, declaration)) = resolver {
            format!(
                "{}\n\n{}",
                linked(&binding.resolver, link),
                block("rust,ignore", declaration)
            )
        } else {
            format!("`{}` (upstream resolver)", binding.resolver)
        };

        let matching = detours.get(&binding.target).map(Vec::as_slice).unwrap_or_default();
        let key = format!("binding-{}", binding.resolver);
        let pipeline = rpc_docs.get(&binding.target);
        if let Some(docs) = pipeline {
            write_document(&directory, &key, docs, &mut written)?;
            if matching.is_empty() {
                continue;
            }
        }

        let mut implementation = native_implementation(
            binding.source.as_ref(),
            &format!("{}{}", binding.target, binding.overload.as_deref().unwrap_or("")),
            false,
            &mut watches,
            &mut sources,
            binding.parameter_types.as_ref(),
        );

        let mut implementation_name = &binding.target;

        let mut implementation_title = "Native implementation";

        if implementation.is_none() {
            if let Some(target) = &binding.rpc_implementation {
                let related = native_implementation(
                    binding.source.as_ref(),
                    &format!("{target}{}", binding.overload.as_deref().unwrap_or("")),
                    false,
                    &mut watches,
                    &mut sources,
                    binding.parameter_types.as_ref(),
                );

                if related.is_some() {
                    implementation = related;

                    implementation_name = target;

                    implementation_title = "Related RPC implementation";
                }
            }
        }

        if pipeline.is_none() {
            let mut docs = format!(
                "Native binding to {}.\nResolved by {resolution}",
                linked(&binding.target, source_link)
            );
            for detour in matching {
                docs.push_str(&format!(
                    "\n\nOverwritten by {}.\n\n{}",
                    linked(&detour.name, &detour.link),
                    block("rust,ignore", &detour.declaration)
                ));
            }
            if !matching.is_empty() {
                docs.push_str("\n\nDetours apply only when installed and enabled; direct binding calls bypass them.");
            }
            if !binding.notes.is_empty() {
                docs.push_str(&format!("\n\n{}", binding.notes));
            }
            append_native(
                &mut docs,
                implementation.as_ref(),
                binding.source.as_ref(),
                implementation_title,
                implementation_name,
            )?;
            write_document(&directory, &key, &docs, &mut written)?;
        }

        for detour in matching {
            let mut docs = format!(
                "Overrides in-game calls to {}.\n\n{}\n\nInvoking `{}` in this project directly skips this detour.",
                linked(&binding.target, &binding.link),
                block("rust,ignore", &binding.signature),
                binding.target
            );

            if pipeline.is_none() {
                docs.push_str(&format!("\n\nResolved by {resolution}"));
            }
            if !detour.notes.is_empty() {
                docs.push_str(&format!("\n\n{}", detour.notes));
            }

            if let Some(pipeline) = pipeline {
                docs.push_str("\n\n");
                docs.push_str(pipeline);
            } else {
                append_native(
                    &mut docs,
                    implementation.as_ref(),
                    binding.source.as_ref(),
                    implementation_title,
                    implementation_name,
                )?;
            }

            write_document(&directory, &format!("detour-{}", detour.name), &docs, &mut written)?;
        }
    }

    for path in watches {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    for key in ["ARGON_SDK_SOURCE_LOCATION", "UE_SOURCE_LOCATION"] {
        println!("cargo:rerun-if-env-changed={key}");
    }

    println!("cargo:rustc-env=UNCHAINED_NATIVE_DOCS_DIR={}", directory.display());

    Ok(())
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn binding_resolver_accepts_named_keys_and_backend_expressions() {
        for attribute in [
            syn::parse_quote!(#[bind_resolved_func(crate::NamedKey)]),
            syn::parse_quote!(#[bind_resolved_func(crate::Backend, &DESCRIPTOR)]),
            syn::parse_quote!(#[bind_resolved_func(crate::Backend<T>, select_descriptor(1, 2))]),
        ] {
            assert!(binding_resolver(&attribute).is_ok());
        }

        for attribute in [
            syn::parse_quote!(#[bind_resolved_func()]),
            syn::parse_quote!(#[bind_resolved_func(Backend,)]),
            syn::parse_quote!(#[bind_resolved_func(Backend, &DESCRIPTOR, &OTHER)]),
            syn::parse_quote!(#[bind_resolved_func(Backend, &DESCRIPTOR,)]),
        ] {
            assert!(binding_resolver(&attribute).is_err());
        }
    }

    #[test]
    fn resolver_previews_are_at_most_eighty_characters() {
        let text = preview(&"λ".repeat(120));

        assert_eq!(text.chars().count(), 80);

        assert!(text.ends_with('…'));

        assert_eq!(preview("first\n    second\tthird"), "first second third");

        assert_eq!(preview(&"x".repeat(80)), "x".repeat(80));
    }

    #[test]
    fn detour_targets_keep_only_the_native_owner_and_method() {
        for path in [
            syn::parse_quote!(Native::Call),
            syn::parse_quote!(crate::Chivalry2::Native::Call),
            syn::parse_quote!(::engine::Native::Call),
        ] {
            assert_eq!(native_target(&path), "Native::Call");
        }
    }

    #[test]
    fn code_fences_preserve_embedded_backticks() {
        assert!(block("cpp", "const char* value = \"```\";").starts_with("````cpp"));
    }

    #[test]
    fn generated_detours_preserve_unicode_source_spans() {
        let root = std::env::temp_dir().join(format!("native-doc-unicode-{}", std::process::id()));

        fs::create_dir_all(root.join("src/Chivalry2")).unwrap();

        fs::create_dir_all(root.join("src/unchained/runtime_modifications")).unwrap();

        fs::write(
            root.join("src/Chivalry2/Native.rs"),
            "impl Native { #[bind_resolved_func(Native__Call)] unsafe fn Call() {} }",
        )
        .unwrap();

        for payload in ["λ", "λλλλλλλλλλλλλλλλλλλλ", "日本語 /* λ */"] {
            let declaration = format!(
                "#[bind_func_detour(Native::Call)] unsafe fn unicode_detour() {{ /* λ */ trace!(\"{payload}\"); }}"
            );

            fs::write(root.join("src/unchained/runtime_modifications/Test.rs"), &declaration).unwrap();

            generate(
                &[
                    root.join("src/Chivalry2"),
                    root.join("src/unchained/runtime_modifications"),
                ],
                &root,
                &root.join("out"),
            )
            .unwrap();

            let docs = fs::read_to_string(root.join("out/native-docs/binding-Native__Call.md")).unwrap();

            assert!(docs.contains(&declaration), "{docs}");
        }

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rpc_docs_keep_the_sender_and_match_native_detour_signatures() {
        let root = std::env::temp_dir().join(format!("native-doc-rpc-{}", std::process::id()));
        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(root.join(".cargo")).unwrap();
        fs::create_dir_all(root.join("Public")).unwrap();
        fs::write(
            root.join(".cargo/config.local.toml"),
            format!(
                "[env]\nARGON_SDK_SOURCE_LOCATION = {{ value = '{}', force = true }}",
                root.display()
            ),
        )
        .unwrap();
        fs::write(
            root.join("Public/Controller.h"),
            "class Controller { public:\nUFUNCTION(Client, Reliable)\nvoid Message(int value);\n};",
        )
        .unwrap();
        fs::write(root.join("Controller.gen.cpp"), "DEFINE_FUNCTION(Controller::execMessage) { Dispatch(); }\nvoid Controller::Message_Implementation(int value) { Handle(value); }").unwrap();
        fs::write(
            src.join("controller.rs"),
            r#"//! Native source: <https://github.com/Chiv2-Community/ArgonSDK/blob/main/Public/Controller.h>.
#[kismet_runtime_bindings("/Script/Fixture.Controller")]
impl Controller {
    /// # Message
    /// Send the request.
    /// ### execMessage
    /// Unpack the arguments.
    /// ###### Message_Validate ######
    /// Check the arguments.
    /// ## Message_Implementation
    /// Apply the request.
    #[kismet_rpc(with_validation = true)]
    pub unsafe fn Message(self: *mut Self, value: i32) -> () {}
    #[kismet_rpc]
    pub unsafe fn Notify(self: *mut Self) {}
}
#[bind_func_detour(Controller::Message)]
unsafe fn send_message(this: *mut Controller, value: i32) {}
/// Handle the message locally.
#[bind_func_detour(Controller::Message_Implementation)]
unsafe fn handle_message(this: *mut Controller, value: i32) {}
#[bind_func_detour(Controller::Message_Validate)]
unsafe fn validate_message(this: *mut Controller, value: i32) -> bool { true }
"#,
        )
        .unwrap();
        generate(&[src], &root, &root).unwrap();
        let directory = root.join("native-docs");
        let docs = |key: &str| fs::read_to_string(directory.join(format!("{key}.md"))).unwrap();
        let sender = docs("binding-Controller__Message");
        assert!(sender.starts_with("Controller::Message RPC Pipeline\n\n# [`Controller::Message`]"));
        assert!(!sender.contains("Reflection native body") && !sender.contains("Overwritten by"));
        for (name, detour, output) in [
            ("Message", "send_message", "()"),
            ("Message_Implementation", "handle_message", "()"),
            ("Message_Validate", "validate_message", "bool"),
        ] {
            let binding = docs(&format!("binding-Controller__{name}"));
            assert_eq!(binding, sender);
            let hover = docs(&format!("detour-{detour}"));
            assert!(hover.contains(&format!(
                "pub unsafe fn {name}(self: *mut Self, value: i32) -> {output};"
            )));
            assert!(hover.contains(&format!("Invoking `Controller::{name}`")));
            assert!(hover.trim_end().ends_with(sender.trim_end()));
            assert!(!hover.contains("Reflection native body"));
        }
        assert!(docs("detour-handle_message").contains("Handle the message locally."));
        let sections: Vec<_> = sender.split("\n\n#").skip(1).collect();
        assert_eq!(sections.len(), 4);
        for (section, remaining_marker) in sections.iter().zip([" ", "##### ", "# ", "## "]) {
            assert!(section.starts_with(remaining_marker), "{section}");
        }
        let header = root.join("Public/Controller.h");
        let cpp = root.join("Controller.gen.cpp");
        for (section, path, line) in [(0, &header, 2), (2, &cpp, 2), (3, &cpp, 1)] {
            assert!(sections[section]
                .lines()
                .next()
                .unwrap()
                .ends_with(&format!("]({})", file_link(path, line).unwrap())));
        }
        for (section, (name, source, note)) in sections.iter().zip([
            (
                "Message",
                "UFUNCTION(Client, Reliable)\nvoid Message(int value);",
                "Send the request.",
            ),
            ("Message_Validate", "", "Check the arguments."),
            (
                "Message_Implementation",
                "void Controller::Message_Implementation(int value) { Handle(value); }",
                "Apply the request.",
            ),
            (
                "execMessage",
                "DEFINE_FUNCTION(Controller::execMessage) { Dispatch(); }",
                "Unpack the arguments.",
            ),
        ]) {
            assert!(section.lines().next().unwrap().contains(&format!("Controller::{name}")));
            let body = if source.is_empty() {
                note.to_owned()
            } else {
                format!("{note}\n\n```cpp\n{source}\n```")
            };
            assert!(section.contains(&format!("\n\n{body}\n\n---\n\n&nbsp;")), "{section}");
        }
        assert!(sender.ends_with("No C++ source available for `Message_Validate`."));
        assert_eq!(docs("binding-Controller__execMessage"), sender);
        let notify = docs("binding-Controller__Notify");
        let header_link = linked("Controller::Notify", &file_link(&header, 1).unwrap());
        let rule = "\n\n---\n\n&nbsp;\n\n";
        assert_eq!(notify, format!("Controller::Notify RPC Pipeline\n\n## {header_link}{rule}## Controller::Notify_Implementation{rule}## Controller::execNotify{rule}{NO_CPP_SOURCES}"));
        assert!(!directory.join("binding-Controller__Notify_Validate.md").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_source_links_do_not_request_local_configuration() {
        let mut docs = String::new();

        append_native(&mut docs, None, None, "Native implementation", "Native::Call").unwrap();

        assert!(docs.ends_with(NO_CPP_SOURCES));

        assert!(!docs.contains(CONFIGURATION_NOTE));
    }

    #[test]
    fn generates_native_type_binding_and_detour_docs_without_an_editor() {
        let root = std::env::temp_dir().join(format!("native-doc-generation-{}", std::process::id()));

        for path in [
            "src/Chivalry2",
            "src/unchained/runtime_modifications",
            ".cargo",
            "cpp/Engine/Source/Test/Public",
            "cpp/Engine/Source/Test/Private",
        ] {
            fs::create_dir_all(root.join(path)).unwrap();
        }

        let cpp_root = Url::from_directory_path(root.join("cpp")).unwrap();

        fs::write(
            root.join(".cargo/config.local.toml"),
            format!("[env]\nUE_SOURCE_LOCATION = {{ value = \"{cpp_root}\", force = true }}\n"),
        )
        .unwrap();

        fs::write(root.join("cpp/Engine/Source/Test/Public/Native.h"),
            "class Native : public Base { public: const FString& Call() const; static void Typed(const FString& Address, float Timeout, Delegate Result) { Forward(Result); } private: int Value; }; class Reflected { public: static void Call(); private: static void Hidden(); };").unwrap();

        fs::write(
            root.join("cpp/Engine/Source/Test/Public/Faction.h"),
            "enum class Faction : unsigned char { First, Second };",
        )
        .unwrap();

        fs::write(
            root.join("cpp/Engine/Source/Test/Private/Native.cpp"),
            "const FString& Native::Call() const { return Value; }\nconst FString& Native::Call(int Index) const { return Other; }\nvoid Native::Rpc_Implementation() { HandleMessage(); }\nvoid Native::Plain_Implementation() { NotTheBoundFunction(); }\nvoid Native::Typed(const FString& Address, float Timeout, Callback Result) { Send(Result); }\nvoid Native::Helper() const { NoBinding(); }\nvoid Native::GlobalHelper() const { FromGlobal(); }\nvoid Native::PrivateGlobal() const { PrivateSource(); }\nvoid Reflected::Call() { ReflectedSource(); }\nvoid Reflected::Hidden() { HiddenSource(); }",
        )
        .unwrap();

        fs::write(root.join("src/Chivalry2/Native.rs"), r#"//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Test/Public/Native.h>.
#[runtime_bindings]
pub struct Native;
/// Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Test/Public/Faction.h>.
/// Faction notes.
#[runtime_bindings]
pub enum Faction { First, Second }
define_pattern_resolver!(Native__Call, ["40 53 48 83 EC 20 48 8B D9 E8 ?? ?? ?? ?? 48 8B"]);
define_pattern_resolver!(Native__Other, ["40 53"]);
define_pattern_resolver!(Native__Rpc, ["40 54"]);
define_pattern_resolver!(Native__Plain, ["40 55"]);
define_pattern_resolver!(Native__Typed, ["40 56"]);
define_offset_resolver!(Native__Provided);
#[runtime_bindings]
impl Native {
    /// # Safety
    /// Keep the instance alive.
    /// Native overload: `() const`
    #[bind_resolved_func(Native__Call)]
    pub unsafe fn Call(&self) -> &FString {}
    #[bind_resolved_func(Native__Other)]
    pub unsafe fn Other(&self) {}
    /// Calls a generated RPC wrapper.
    /// Native RPC implementation: `Native::Rpc_Implementation`
    #[bind_resolved_func(Native__Rpc)]
    pub unsafe fn Rpc(&self) {}
    #[bind_resolved_func(Native__Plain)]
    pub unsafe fn Plain(&self) {}
    #[bind_resolved_func(Native__Typed)]
    pub unsafe fn Typed(address: *const FString, timeout: f32, #[native_by_value] callback: *mut Callback) {}
    #[bind_resolved_func(Native__Provided)]
    pub unsafe fn Provided(&self) {}
    /// Helper notes.
    fn Helper(&self) {}
}
#[runtime_bindings]
impl Native {
    pub unsafe fn GlobalHelper(&self) {}
    fn PrivateGlobal(&self) {}
}
#[kismet_runtime_bindings("/Script/Fixture.Reflected")]
impl Reflected {
    /// Reflected safety notes.
    pub unsafe fn Call() {}
    unsafe fn Hidden() {}
    #[dummy]
    pub unsafe fn Observed() {}
}
impl Unannotated {
    fn Ignored(&self) {}
}
"#).unwrap();

        fs::write(
            root.join("src/unchained/runtime_modifications/Test.rs"),
            "#[bind_func_detour(Native::Call)]\nunsafe fn call_detour() { replacement(); }\n#[bind_func_detour(Native::Rpc)]\nunsafe fn rpc_detour() {}",
        )
        .unwrap();

        generate(
            &[
                root.join("src/Chivalry2"),
                root.join("src/unchained/runtime_modifications"),
            ],
            &root,
            &root.join("out"),
        )
        .unwrap();

        let directory = root.join("out/native-docs");

        let class = fs::read_to_string(directory.join("type-Native.md")).unwrap();

        assert!(class.starts_with("Native class definition:"));

        assert!(!class.contains("Native class:"));

        assert!(class.contains("class Native : public Base"));

        assert!(class.contains("private: int Value;"));

        let faction = fs::read_to_string(directory.join("type-Faction.md")).unwrap();

        assert!(faction.contains("enum class Faction : unsigned char { First, Second };"));

        assert!(faction.contains("Faction notes."));

        assert!(!faction.contains("Native enum:"));

        assert!(!faction.contains("Native source:"));

        assert!(!faction.contains("Native.h"));

        let binding = fs::read_to_string(directory.join("binding-Native__Call.md")).unwrap();

        assert!(binding.contains("Overwritten by [`call_detour`](file:"));

        assert!(binding.contains(".\nResolved by "));

        assert!(!binding.contains(".\n\nResolved by "));

        assert!(binding.contains("Detours apply only when installed and enabled;"));

        assert!(binding.contains("Keep the instance alive."));

        assert!(binding.contains("const FString& Native::Call() const { return Value; }"));

        assert!(!binding.contains(CONFIGURATION_NOTE));

        let resolver_preview = binding
            .split("```rust,ignore\n")
            .nth(1)
            .unwrap()
            .lines()
            .next()
            .unwrap();

        assert_eq!(resolver_preview.chars().count(), 80);

        assert!(resolver_preview.ends_with('…'));

        assert!(binding.contains("#[bind_func_detour(Native::Call)]\nunsafe fn call_detour() { replacement(); }"));

        let other = fs::read_to_string(directory.join("binding-Native__Other.md")).unwrap();

        assert!(!other.contains("Overwritten by"));

        assert!(!other.contains("Detours apply only when"));

        assert!(other.ends_with(NO_CPP_SOURCES));

        let rpc = fs::read_to_string(directory.join("binding-Native__Rpc.md")).unwrap();

        assert!(rpc.starts_with("Native binding to [`Native::Rpc`]"));

        assert!(rpc.contains("Calls a generated RPC wrapper."));

        assert!(!rpc.contains("Native RPC implementation:"));

        assert!(rpc.contains("Related RPC implementation: [`Native::Rpc_Implementation`]"));

        assert!(rpc.contains("void Native::Rpc_Implementation() { HandleMessage(); }"));

        assert!(!rpc.contains(NO_CPP_SOURCES));

        let rpc_detour = fs::read_to_string(directory.join("detour-rpc_detour.md")).unwrap();

        assert!(rpc_detour.starts_with("Overrides in-game calls to [`Native::Rpc`]"));

        assert!(rpc_detour.contains("Related RPC implementation:"));

        assert!(rpc_detour.contains("HandleMessage();"));

        let plain = fs::read_to_string(directory.join("binding-Native__Plain.md")).unwrap();

        assert!(plain.ends_with(NO_CPP_SOURCES));

        assert!(!plain.contains("NotTheBoundFunction"));

        let typed = fs::read_to_string(directory.join("binding-Native__Typed.md")).unwrap();

        let provided = fs::read_to_string(directory.join("binding-Native__Provided.md")).unwrap();

        assert!(provided.contains("define_offset_resolver!(Native__Provided)"));

        assert!(!provided.contains("upstream resolver"));

        assert!(typed
            .contains("void Native::Typed(const FString& Address, float Timeout, Callback Result) { Send(Result); }"));

        assert!(!typed.contains("Native overload:"));

        assert!(!typed.contains("Forward(Result)"));

        for name in ["Helper", "GlobalHelper", "PrivateGlobal"] {
            assert!(!directory.join(format!("method-Native__{name}.md")).exists());

            assert!(!directory.join(format!("binding-Native__{name}.md")).exists());
        }

        assert!(!directory.join("method-Unannotated__Ignored.md").exists());

        for (name, source) in [("Call", "ReflectedSource();"), ("Hidden", "HiddenSource();")] {
            let method = fs::read_to_string(directory.join(format!("binding-Reflected__{name}.md"))).unwrap();

            assert!(method.contains(&format!("Reflection native body: /Script/Fixture.Reflected::{name}")));

            assert!(method.contains(source));

            assert!(method.contains("Native.cpp#L"));
        }

        let reflected = fs::read_to_string(directory.join("binding-Reflected__Call.md")).unwrap();

        assert!(reflected.contains("Reflected safety notes."));

        assert!(!directory.join("binding-Reflected__Observed.md").exists());

        let cpp = root.join("cpp/Engine/Source/Test/Private/Native.cpp");

        fs::write(
            &cpp,
            format!(
                "{}\nvoid Native::Rpc() {{ ProcessEvent(); }}",
                fs::read_to_string(&cpp).unwrap()
            ),
        )
        .unwrap();

        generate(
            &[
                root.join("src/Chivalry2"),
                root.join("src/unchained/runtime_modifications"),
            ],
            &root,
            &root.join("out"),
        )
        .unwrap();

        let rpc = fs::read_to_string(directory.join("binding-Native__Rpc.md")).unwrap();

        assert!(rpc.contains("Native implementation: [`Native::Rpc`]"));

        assert!(rpc.contains("void Native::Rpc() { ProcessEvent(); }"));

        assert!(!rpc.contains("Related RPC implementation"));

        let detour = fs::read_to_string(directory.join("detour-call_detour.md")).unwrap();

        assert!(detour.contains("pub unsafe fn Call(&self) -> &FString;"));

        assert!(detour.contains("Native implementation:"));

        let rust = root.join("src/Chivalry2/Native.rs");

        let aliased = fs::read_to_string(&rust)
            .unwrap()
            .replace("pub struct Native;", "pub type Native = TArray<TCHAR>;")
            .replace("impl Native {", "impl TArray<TCHAR> {");

        fs::write(&rust, aliased).unwrap();

        generate(
            &[
                root.join("src/Chivalry2"),
                root.join("src/unchained/runtime_modifications"),
            ],
            &root,
            &root.join("out"),
        )
        .unwrap();

        let binding = fs::read_to_string(directory.join("binding-Native__Call.md")).unwrap();

        assert!(binding.contains("Native binding to [`Native::Call`]"));

        assert!(binding.contains("Overwritten by [`call_detour`]"));

        assert!(binding.contains("const FString& Native::Call() const"));

        fs::write(
            root.join("cpp/Engine/Source/Test/Private/Native.cpp"),
            "// No function body.",
        )
        .unwrap();

        generate(
            &[
                root.join("src/Chivalry2"),
                root.join("src/unchained/runtime_modifications"),
            ],
            &root,
            &root.join("out"),
        )
        .unwrap();

        let binding = fs::read_to_string(directory.join("binding-Native__Call.md")).unwrap();

        assert!(binding.ends_with(NO_CPP_SOURCES));

        let rpc = fs::read_to_string(directory.join("binding-Native__Rpc.md")).unwrap();

        assert!(rpc.ends_with(NO_CPP_SOURCES));

        let detour = fs::read_to_string(directory.join("detour-call_detour.md")).unwrap();

        assert!(detour.ends_with(NO_CPP_SOURCES));

        fs::write(
            root.join(".cargo/config.local.toml"),
            format!("[env]\nUE_SOURCE_LOCATION = {{ value = \"{UE}\", force = true }}\n"),
        )
        .unwrap();

        generate(
            &[
                root.join("src/Chivalry2"),
                root.join("src/unchained/runtime_modifications"),
            ],
            &root,
            &root.join("out"),
        )
        .unwrap();

        let class = fs::read_to_string(directory.join("type-Native.md")).unwrap();

        assert_eq!(class, CONFIGURATION_NOTE);

        fs::write(root.join("src/unchained/runtime_modifications/Test.rs"), "").unwrap();

        generate(
            &[
                root.join("src/Chivalry2"),
                root.join("src/unchained/runtime_modifications"),
            ],
            &root,
            &root.join("out"),
        )
        .unwrap();

        let binding = fs::read_to_string(directory.join("binding-Native__Call.md")).unwrap();

        assert!(!binding.contains("Overwritten by"));

        assert!(!binding.contains("Detours apply only when"));

        fs::remove_dir_all(root).unwrap();
    }
}
