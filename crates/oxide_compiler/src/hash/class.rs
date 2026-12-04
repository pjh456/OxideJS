//! 类相关 AST 节点的结构哈希（ClassElement/ClassExpression 等）。

use super::*;

pub(super) fn hash_class_element(element: &ClassElement, h: &mut rustc_hash::FxHasher, include_binding_names: bool) {
    hash_match!(HashDomain::ClassElement, element, h, {
        ClassElement::MethodDefinition(method) => {
            method.r#static.hash(h);
            method.computed.hash(h);
            std::mem::discriminant(&method.kind).hash(h);
            method.value.r#async.hash(h);
            method.value.generator.hash(h);
            property::hash_property_key(&method.key, h, include_binding_names);
            if method.computed {
                property::hash_property_key(&method.key, h, include_binding_names);
            }
            (method.value.params.items.len() as u32).hash(h);
            for param in &method.value.params.items {
                if include_binding_names {
                    hash_binding_pattern(&param.pattern, h);
                }
                // 参数默认值表达式是字节码依赖（发射时求值入池），两种粒度下均计入。
                if let Some(init) = &param.initializer {
                    expression::hash_expression(init, h, include_binding_names);
                }
            }
            if let Some(body) = &method.value.body {
                hash_function_body(body, h, include_binding_names);
            }
        }
        ClassElement::PropertyDefinition(prop) => {
            prop.r#static.hash(h);
            prop.computed.hash(h);
            property::hash_property_key(&prop.key, h, include_binding_names);
            if let Some(value) = &prop.value {
                expression::hash_expression(value, h, include_binding_names);
            }
        }
        ClassElement::StaticBlock(block) => {
            for stmt in &block.body {
                statement::hash_statement(stmt, h, include_binding_names);
            }
        }
        ClassElement::AccessorProperty(prop) => {
            prop.r#static.hash(h);
            prop.computed.hash(h);
            property::hash_property_key(&prop.key, h, include_binding_names);
            if let Some(value) = &prop.value {
                expression::hash_expression(value, h, include_binding_names);
            }
        }
        // TS 索引签名变体在 JS 模式（SourceType::unambiguous）下不可达，落入兜底。
        _ => {}
    });
}
