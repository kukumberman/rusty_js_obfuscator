use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{collections::HashMap, env, fs, path::Path};
use swc_atoms::Atom;
use swc_common::{DUMMY_SP, FileName, SourceMap, SyntaxContext, sync::Lrc};
use swc_ecma_ast::*;
use swc_ecma_codegen::{Config, Emitter, text_writer::JsWriter};
use swc_ecma_parser::{Parser, StringInput, Syntax};
use swc_ecma_visit::{VisitMut, VisitMutWith};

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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();

    if args.len() < 2 {
        eprintln!("Usage: {} <path_to_js_file>", args[0]);
        std::process::exit(1);
    }

    let input_path = Path::new(&args[1]);

    let filename = input_path.file_name().unwrap();
    let filename_str = filename.to_str().unwrap();
    let source = fs::read_to_string(input_path)?;

    let file_name = FileName::Real(input_path.into());
    let cm: Lrc<SourceMap> = Default::default();
    let fm = cm.new_source_file(file_name.into(), source);

    // Parse
    let mut parser = Parser::new(Syntax::default(), StringInput::from(&*fm), None);
    let mut module = parser.parse_module().expect("parse_module failed");

    // Transform
    module.visit_mut_with(&mut ReplaceInlineStringsWithBase64);
    module.visit_mut_with(&mut ReplaceInlineNumbers);
    module.visit_mut_with(&mut DotNotationToBracketNotation);
    module.visit_mut_with(&mut InjectStringPool::default());
    module.visit_mut_with(&mut ModifyVariableName::default());

    // Codegen
    let mut buffer = Vec::with_capacity(4096);

    let mut cfg = Config::default();
    cfg.minify = false;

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
