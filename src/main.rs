use base64::{Engine as _, engine::general_purpose::STANDARD};
use json_strip_comments;
use serde::Deserialize;
use serde_json;
use std::{collections::HashMap, env, fs, path::Path};
use swc_atoms::Atom;
use swc_common::{DUMMY_SP, FileName, SourceMap, SyntaxContext, sync::Lrc};
use swc_ecma_ast::*;
use swc_ecma_codegen::{Config, Emitter, text_writer::JsWriter};
use swc_ecma_parser::{Parser, StringInput, Syntax};
use swc_ecma_visit::{VisitMut, VisitMutWith};
use wasm_bindgen::prelude::*;

#[derive(Debug, Deserialize)]
struct ObfuscatorConfig {
    minify: bool,
    steps: Vec<ObfuscatorStep>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "$type")]
enum ObfuscatorStep {
    WrapIntoIIFE { config: ConfigWrapIntoIIFE },
    ModifyVariableName,
    ReplaceInlineNumbers,
    ReplaceInlineStringsWithBase64,
    DotNotationToBracketNotation,
    InjectStringPool,
}

impl ObfuscatorStep {
    fn to_visitor(&self) -> Box<dyn VisitMut> {
        match self {
            ObfuscatorStep::WrapIntoIIFE { config } => Box::new(WrapIntoIIFE {
                config: config.clone(),
            }),
            ObfuscatorStep::ModifyVariableName => Box::new(ModifyVariableName::default()),
            ObfuscatorStep::ReplaceInlineNumbers => Box::new(ReplaceInlineNumbers),
            ObfuscatorStep::ReplaceInlineStringsWithBase64 => {
                Box::new(ReplaceInlineStringsWithBase64)
            }
            ObfuscatorStep::DotNotationToBracketNotation => Box::new(DotNotationToBracketNotation),
            ObfuscatorStep::InjectStringPool => Box::new(InjectStringPool::default()),
        }
    }
}

#[derive(Debug, Default, Clone, Deserialize)]
struct ConfigWrapIntoIIFE {
    include_params_and_arguments: bool,
}

#[derive(Default)]
struct WrapIntoIIFE {
    config: ConfigWrapIntoIIFE,
}

impl VisitMut for WrapIntoIIFE {
    fn visit_mut_module(&mut self, module: &mut Module) {
        let original_body = std::mem::take(&mut module.body);

        let mut import_stmts: Vec<ImportDecl> = vec![];
        let mut inner_stmts: Vec<Stmt> = Vec::with_capacity(original_body.len());

        for item in original_body {
            match item {
                ModuleItem::Stmt(stmt) => inner_stmts.push(stmt),
                ModuleItem::ModuleDecl(decl) => match decl {
                    ModuleDecl::Import(import_decl) => import_stmts.push(import_decl),
                    other => {
                        eprintln!("WrapInIIFE visit_mut_module is ignored");
                        eprintln!("\tFound unsupported statement (see below)");
                        eprintln!("{:#?}", other);
                        return;
                    }
                },
            }
        }

        // todo: handle case
        /*
        import { add as sum, sub as minus } from "./math.js";
        */

        let imports: Vec<&str> = import_stmts
            .iter()
            .flat_map(|import_decl| {
                import_decl
                    .specifiers
                    .iter()
                    .map(|import_specifier| match import_specifier {
                        ImportSpecifier::Named(named) => return named.local.sym.as_ref(),
                        ImportSpecifier::Default(default) => return default.local.sym.as_ref(),
                        ImportSpecifier::Namespace(namespace) => {
                            return namespace.local.sym.as_ref();
                        }
                    })
            })
            .collect();

        let mut params: Vec<Param> = vec![];
        let mut args: Vec<ExprOrSpread> = vec![];

        if self.config.include_params_and_arguments {
            params.extend(imports.iter().map(|x| Param {
                span: DUMMY_SP,
                decorators: vec![],
                pat: Pat::Ident(BindingIdent {
                    id: x.to_string().into(),
                    type_ann: None,
                }),
            }));

            args.extend(imports.iter().map(|x| ExprOrSpread {
                spread: None,
                expr: Box::new(Expr::Ident(x.to_string().into())),
            }));
        }

        let func_expr = Expr::Fn(FnExpr {
            ident: None,
            function: Box::new(Function {
                params,
                decorators: vec![],
                span: DUMMY_SP,
                ctxt: SyntaxContext::empty(),
                body: Some(BlockStmt {
                    span: DUMMY_SP,
                    ctxt: SyntaxContext::empty(),
                    stmts: inner_stmts,
                }),
                is_generator: false,
                is_async: false,
                type_params: None,
                return_type: None,
            }),
        });

        let paren_expr = Expr::Paren(ParenExpr {
            span: DUMMY_SP,
            expr: Box::new(func_expr),
        });

        let call_expr = Expr::Call(CallExpr {
            span: DUMMY_SP,
            ctxt: SyntaxContext::empty(),
            callee: Callee::Expr(Box::new(paren_expr)),
            args,
            type_args: None,
        });

        let capacity = import_stmts.len() + 1;
        let mut new_body: Vec<ModuleItem> = Vec::with_capacity(capacity);

        new_body.extend(
            import_stmts
                .into_iter()
                .map(|x| ModuleItem::ModuleDecl(ModuleDecl::Import(x))),
        );

        new_body.push(ModuleItem::Stmt(Stmt::Expr(ExprStmt {
            span: DUMMY_SP,
            expr: Box::new(call_expr),
        })));

        module.body = new_body;
    }
}

#[derive(Default)]
struct ModifyVariableName {
    index: i32,
    mapping: HashMap<Atom, String>,
}

impl VisitMut for ModifyVariableName {
    fn visit_mut_var_decl(&mut self, var_decl: &mut VarDecl) {
        for declarator in &mut var_decl.decls {
            if let Pat::Ident(ident) = &mut declarator.name {
                let new_name = format!("_0x{:x}", self.index);
                self.index += 1;
                self.mapping.insert(ident.id.sym.clone(), new_name.clone());
                ident.id.sym = new_name.into();
            }
        }

        var_decl.visit_mut_children_with(self);
    }

    fn visit_mut_ident(&mut self, ident: &mut Ident) {
        if let Some(new_name) = self.mapping.get(&ident.sym) {
            ident.sym = new_name.as_str().into();
        }
    }
}

struct ReplaceInlineNumbers;

impl VisitMut for ReplaceInlineNumbers {
    fn visit_mut_expr(&mut self, expr: &mut Expr) {
        expr.visit_mut_children_with(self);

        if let Expr::Lit(Lit::Num(num)) = expr {
            let number_as_string = num.value.to_string();

            // builds expression like `+"0.5"`
            /* Expr::Unary(UnaryExpr {
                span: DUMMY_SP,
                op: UnaryOp::Plus,
                arg: Box::new(Expr::Lit(Lit::Str(number_as_string.into()))),
            }); */

            let number_ident = Ident::new("Number".into(), DUMMY_SP, SyntaxContext::empty());

            *expr = Expr::Call(CallExpr {
                span: DUMMY_SP,
                ctxt: SyntaxContext::empty(),
                callee: Callee::Expr(Box::new(Expr::Ident(number_ident))),
                args: vec![ExprOrSpread {
                    spread: None,
                    expr: Box::new(Expr::Lit(Lit::Str(number_as_string.into()))),
                }],
                type_args: None,
            });
        }
    }
}

struct ReplaceInlineStringsWithBase64;

impl VisitMut for ReplaceInlineStringsWithBase64 {
    fn visit_mut_expr(&mut self, expr: &mut Expr) {
        expr.visit_mut_children_with(self);

        if let Expr::Lit(Lit::Str(string)) = expr {
            let bytes = string.value.as_bytes();
            let encoded = STANDARD.encode(bytes);

            let member_expr = Expr::Member(MemberExpr {
                span: DUMMY_SP,
                obj: Box::new(Expr::Ident("window".into())),
                prop: MemberProp::Ident("atob".into()),
            });

            *expr = Expr::Call(CallExpr {
                span: DUMMY_SP,
                ctxt: SyntaxContext::empty(),
                callee: Callee::Expr(Box::new(member_expr)),
                args: vec![ExprOrSpread {
                    spread: None,
                    expr: Box::new(Expr::Lit(Lit::Str(encoded.into()))),
                }],
                type_args: None,
            });
        }
    }
}

/// Transforms expression like `console.log("hello")` to `console["log"]("hello")`
struct DotNotationToBracketNotation;

impl VisitMut for DotNotationToBracketNotation {
    fn visit_mut_member_expr(&mut self, member: &mut MemberExpr) {
        member.visit_mut_children_with(self);

        if let MemberProp::Ident(prop_ident) = &member.prop {
            let key: &str = prop_ident.sym.as_ref();

            member.prop = MemberProp::Computed(ComputedPropName {
                span: DUMMY_SP,
                expr: Box::new(Expr::Lit(Lit::Str(key.into()))),
            });
        }
    }
}

/// Injects `const STRING_POOL_ARRAY = []` (at the top of the file) that contains all inlined strings.
/// Replaces all inlined strings with coresponding entry from array.
/// Example: from `console.log("hello")` to `console.log(STRING_POOL_ARRAY[0])`
#[derive(Default)]
struct InjectStringPool {
    mapping: HashMap<String, i32>,
}

impl VisitMut for InjectStringPool {
    fn visit_mut_module(&mut self, module: &mut Module) {
        module.visit_mut_children_with(self);

        let mut temp: Vec<_> = self.mapping.iter().collect();
        temp.sort_by_key(|kvp| *kvp.1);
        let values: Vec<_> = temp.into_iter().map(|kvp| kvp.0.to_owned()).collect();

        let elems: Vec<Option<ExprOrSpread>> = values
            .into_iter()
            .map(|string| {
                Some(ExprOrSpread {
                    spread: None,
                    expr: Box::new(Expr::Lit(Lit::Str(Str {
                        span: DUMMY_SP,
                        value: string.into(),
                        raw: None,
                    }))),
                })
            })
            .collect();

        let array_decl = ModuleItem::Stmt(Stmt::Decl(Decl::Var(Box::new(VarDecl {
            span: DUMMY_SP,
            ctxt: SyntaxContext::default(),
            kind: VarDeclKind::Const,
            declare: false,
            decls: vec![VarDeclarator {
                span: DUMMY_SP,
                name: Pat::Ident(BindingIdent {
                    id: Ident::new(STRING_POOL_NAME.into(), DUMMY_SP, SyntaxContext::empty()),
                    type_ann: None,
                }),
                init: Some(Box::new(Expr::Array(ArrayLit {
                    span: DUMMY_SP,
                    elems,
                }))),
                definite: false,
            }],
        }))));

        module.body.insert(0, array_decl);
    }

    fn visit_mut_expr(&mut self, expr: &mut Expr) {
        expr.visit_mut_children_with(self);

        if let Expr::Lit(Lit::Str(string)) = expr {
            let bytes = string.value.as_bytes();

            let string_value = match String::from_utf8(bytes.to_vec()) {
                Ok(string_value) => string_value,
                Err(_) => {
                    println!("InjectStringPool visit_mut_expr ignoring failed String::from_utf8");
                    return;
                }
            };

            let len = self.mapping.len() as i32;
            let index = self.mapping.entry(string_value).or_insert(len);

            *expr = build_pool_access(*index);
        }
    }
}

static STRING_POOL_NAME: &str = "STRING_POOL_ARRAY";

fn build_pool_access(index: i32) -> Expr {
    Expr::Member(MemberExpr {
        span: DUMMY_SP,
        obj: Box::new(Expr::Ident(Ident::new(
            STRING_POOL_NAME.into(),
            DUMMY_SP,
            SyntaxContext::empty(),
        ))),
        prop: MemberProp::Computed(ComputedPropName {
            span: DUMMY_SP,
            expr: Box::new(Expr::Lit(Lit::Num(Number {
                span: DUMMY_SP,
                value: index as f64,
                raw: None,
            }))),
        }),
    })
}

fn process_anonymous_source(
    source: &str,
    obfuscator_config: &ObfuscatorConfig,
) -> Result<String, Box<dyn std::error::Error>> {
    let file_name = FileName::Anon;
    let cm: Lrc<SourceMap> = Default::default();
    let fm = cm.new_source_file(file_name.into(), source.to_string());

    let mut parser = Parser::new(Syntax::default(), StringInput::from(&*fm), None);
    let mut module = parser.parse_module().expect("parse_module failed");

    let mut pipeline: Vec<Box<dyn VisitMut>> = obfuscator_config
        .steps
        .iter()
        .map(|x| x.to_visitor())
        .collect();

    for visitor in pipeline.iter_mut() {
        module.visit_mut_with(visitor.as_mut());
    }

    let mut buffer = Vec::with_capacity(4096);

    let mut cfg = Config::default();
    cfg.minify = obfuscator_config.minify;

    let wr = JsWriter::new(cm.clone(), "\n", &mut buffer, None);

    let mut emitter = Emitter {
        cfg,
        cm: cm.clone(),
        comments: None,
        wr,
    };

    emitter.emit_module(&module)?;

    let output = String::from_utf8(buffer)?;

    Ok(output)
}

#[wasm_bindgen]
extern "C" {
    fn alert(s: &str);

    #[wasm_bindgen(js_namespace = console)]
    fn log(s: &str);
}

#[wasm_bindgen]
pub fn greet(name: &str) {
    alert(&format!("Hello, {}!", name));
}

#[wasm_bindgen]
pub fn obfuscate_source(source: &str, js_config: JsValue) -> Result<String, JsValue> {
    let config: ObfuscatorConfig = serde_wasm_bindgen::from_value(js_config)?;
    match process_anonymous_source(source, &config) {
        Ok(output) => Ok(output),
        Err(err) => Err(JsValue::from_str(err.to_string().as_str())),
    }
}

const BUILD_TIMESTAMP: &str = env!("BUILD_TIMESTAMP");

#[wasm_bindgen]
pub fn get_build_timestamp() -> String {
    BUILD_TIMESTAMP.to_string()
}

#[cfg(target_arch = "wasm32")]
fn main() {
    log("Hello, world!");
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();

    if args.len() < 3 {
        eprintln!("Usage: {} <path_to_js_file> <path_to_json_config>", args[0]);
        std::process::exit(1);
    }

    let input_path = Path::new(&args[1]);
    let config_path = Path::new(&args[2]);

    let filename = input_path.file_name().unwrap();
    let filename_str = filename.to_str().unwrap();
    let source = fs::read_to_string(input_path)?;

    let mut config_source = fs::read_to_string(config_path)?;
    json_strip_comments::strip(&mut config_source)?;
    let obfuscator_config: ObfuscatorConfig = serde_json::from_str(&config_source)?;

    let file_name = FileName::Real(input_path.into());
    let cm: Lrc<SourceMap> = Default::default();
    let fm = cm.new_source_file(file_name.into(), source);

    // Parse
    let mut parser = Parser::new(Syntax::default(), StringInput::from(&*fm), None);
    let mut module = parser.parse_module().expect("parse_module failed");

    // Transform
    let mut pipeline: Vec<Box<dyn VisitMut>> = obfuscator_config
        .steps
        .iter()
        .map(|x| x.to_visitor())
        .collect();

    for visitor in pipeline.iter_mut() {
        module.visit_mut_with(visitor.as_mut());
    }

    // Codegen
    let mut buffer = Vec::with_capacity(4096);

    let mut cfg = Config::default();
    cfg.minify = obfuscator_config.minify;

    let wr = JsWriter::new(cm.clone(), "\n", &mut buffer, None);

    let mut emitter = Emitter {
        cfg,
        cm: cm.clone(),
        comments: None,
        wr,
    };

    emitter.emit_module(&module)?;

    let output = String::from_utf8(buffer)?;

    // Write to file
    let mut out_path = env::current_dir()?;
    out_path.push("out");
    out_path.push(filename_str);

    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)?;
    }

    fs::write(&out_path, output)?;

    println!("Written to {:?}", &out_path);

    Ok(())
}
