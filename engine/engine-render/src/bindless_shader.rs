//! Lowers the GLSL placeholders of `shaders/bindless_material.glsl` to a texture array.
//!
//! naga's GLSL frontend has neither arrays of textures nor `nonuniformEXT`, while its SPIR-V
//! backend supports both. The GLSL therefore declares one texture and helpers with placeholder
//! bodies; [`lower_bindless_textures`] turns the texture into an array and writes the bodies.
//! `build.rs` includes this file too, so built-in and user surface shaders share the code.

use naga::valid::Capabilities;
use naga::{Expression, Literal, Module, SampleLevel, Span, Statement};

/// Length of the texture array, in the shaders and in the descriptor set layout.
pub const BINDLESS_TEXTURE_CAPACITY: u32 = 16_384;

const OP_CAPABILITY: u32 = 17;
const OP_DECORATE: u32 = 71;
const OP_SAMPLED_IMAGE: u32 = 86;
const DECORATION_NON_UNIFORM: u32 = 5300;
const CAPABILITY_SAMPLED_IMAGE_ARRAY_NON_UNIFORM_INDEXING: u32 = 5307;
const SPIRV_HEADER_WORDS: usize = 5;

/// Validator capabilities of a module that went through [`lower_bindless_textures`].
pub fn bindless_capabilities() -> Capabilities {
    Capabilities::IMMEDIATES
        | Capabilities::TEXTURE_AND_SAMPLER_BINDING_ARRAY
        | Capabilities::TEXTURE_AND_SAMPLER_BINDING_ARRAY_NON_UNIFORM_INDEXING
}

/// Replaces the placeholder texture with an array and writes the bodies of its helpers.
/// The first argument of every helper is the index in the array.
pub fn lower_bindless_textures(module: &mut Module) -> Result<(), String> {
    let global = |name: &str| {
        module
            .global_variables
            .iter()
            .find(|(_, variable)| variable.name.as_deref() == Some(name))
            .map(|(handle, _)| handle)
            .ok_or_else(|| format!("bindless shader has no global {name}"))
    };
    let textures = global("rve_bindless_textures")?;
    let sampler = global("rve_bindless_sampler")?;
    let array = naga::Type {
        name: None,
        inner: naga::TypeInner::BindingArray {
            base: module.global_variables[textures].ty,
            size: naga::ArraySize::Constant(
                std::num::NonZeroU32::new(BINDLESS_TEXTURE_CAPACITY).expect("non-zero capacity"),
            ),
        },
    };
    module.global_variables[textures].ty = module.types.insert(array, Span::UNDEFINED);

    let mut helpers = 0;
    for (_, function) in module.functions.iter_mut() {
        let name = match function.name.as_deref() {
            Some(name) if name.starts_with("rve_bindless_") => name.to_owned(),
            _ => continue,
        };
        let mut expressions = naga::Arena::new();
        let mut append = |expression| expressions.append(expression, Span::UNDEFINED);
        let arguments = (0..function.arguments.len() as u32)
            .map(|index| append(Expression::FunctionArgument(index)))
            .collect::<Vec<_>>();
        let base = append(Expression::GlobalVariable(textures));
        let sampler = append(Expression::GlobalVariable(sampler));
        // Literals stay outside the emitted range, so they come before the first access.
        let base_level = append(Expression::Literal(Literal::I32(0)));
        let image = append(Expression::Access {
            base,
            index: arguments[0],
        });
        let sample = |level| Expression::ImageSample {
            image,
            sampler,
            gather: None,
            coordinate: arguments[1],
            array_index: None,
            offset: None,
            level,
            depth_ref: None,
            clamp_to_edge: false,
        };
        let result = append(match name.as_str() {
            "rve_bindless_sample" => sample(SampleLevel::Bias(arguments[2])),
            "rve_bindless_sample_lod" => sample(SampleLevel::Exact(arguments[2])),
            "rve_bindless_sample_grad" => sample(SampleLevel::Gradient {
                x: arguments[2],
                y: arguments[3],
            }),
            "rve_bindless_texture_size" => Expression::ImageQuery {
                image,
                query: naga::ImageQuery::Size {
                    level: Some(base_level),
                },
            },
            _ => return Err(format!("unknown bindless helper {name}")),
        });
        function.expressions = expressions;
        function.local_variables = naga::Arena::new();
        function.named_expressions.clear();
        function.body = naga::Block::from_vec(vec![
            Statement::Emit(naga::Range::new_from_bounds(image, result)),
            Statement::Return {
                value: Some(result),
            },
        ]);
        helpers += 1;
    }
    if helpers == 4 {
        Ok(())
    } else {
        Err(format!(
            "bindless shader has {helpers} helpers instead of 4"
        ))
    }
}

/// Completes what naga leaves out for non-uniform indexing: the capability of sampled image
/// arrays, and `NonUniform` on combined image samplers made from a non-uniform image, which
/// VUID-RuntimeSpirv-NonUniform-06274 requires on the operand of a sampling instruction.
pub fn complete_non_uniform_spirv(words: &[u32]) -> Vec<u32> {
    let instructions = || {
        let mut offset = SPIRV_HEADER_WORDS;
        std::iter::from_fn(move || {
            let first = *words.get(offset)?;
            let start = offset;
            offset += (first >> 16).max(1) as usize;
            Some((first & 0xffff, start, words.get(start..offset)?))
        })
    };
    let mut non_uniform = std::collections::HashSet::new();
    let mut decorations = Vec::new();
    for (opcode, _, instruction) in instructions() {
        match (opcode, instruction) {
            (OP_DECORATE, [_, target, DECORATION_NON_UNIFORM]) => {
                non_uniform.insert(*target);
            }
            (OP_SAMPLED_IMAGE, [_, _, result, image, _]) if non_uniform.contains(image) => {
                decorations.extend([3 << 16 | OP_DECORATE, *result, DECORATION_NON_UNIFORM]);
            }
            _ => {}
        }
    }
    if non_uniform.is_empty() {
        return words.to_vec();
    }
    let position = |wanted| {
        instructions()
            .find(|(opcode, ..)| *opcode == wanted)
            .map_or(words.len(), |(_, start, _)| start)
    };
    let capability = position(OP_CAPABILITY);
    let decorate = position(OP_DECORATE);
    let mut completed = Vec::with_capacity(words.len() + decorations.len() + 2);
    completed.extend_from_slice(&words[..capability]);
    completed.extend([
        2 << 16 | OP_CAPABILITY,
        CAPABILITY_SAMPLED_IMAGE_ARRAY_NON_UNIFORM_INDEXING,
    ]);
    completed.extend_from_slice(&words[capability..decorate]);
    completed.extend(decorations);
    completed.extend_from_slice(&words[decorate..]);
    completed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_uniform_sampled_images_get_the_capability_and_decoration() {
        let op = |opcode: u32, operands: &[u32]| {
            let mut words = vec![((operands.len() as u32 + 1) << 16) | opcode];
            words.extend_from_slice(operands);
            words
        };
        let module = |decorated: bool| {
            let mut words = vec![0x0723_0203, 0x0001_0300, 0, 100, 0];
            words.extend(op(OP_CAPABILITY, &[1]));
            if decorated {
                words.extend(op(OP_DECORATE, &[10, DECORATION_NON_UNIFORM]));
            }
            words.extend(op(OP_SAMPLED_IMAGE, &[1, 20, 10, 30]));
            words.extend(op(OP_SAMPLED_IMAGE, &[1, 21, 11, 30]));
            words
        };
        // A module without non-uniform images stays as it is.
        assert_eq!(complete_non_uniform_spirv(&module(false)), module(false));

        let mut expected = module(false)[..SPIRV_HEADER_WORDS].to_vec();
        expected.extend(op(
            OP_CAPABILITY,
            &[CAPABILITY_SAMPLED_IMAGE_ARRAY_NON_UNIFORM_INDEXING],
        ));
        expected.extend(op(OP_CAPABILITY, &[1]));
        expected.extend(op(OP_DECORATE, &[20, DECORATION_NON_UNIFORM]));
        expected.extend(op(OP_DECORATE, &[10, DECORATION_NON_UNIFORM]));
        expected.extend(op(OP_SAMPLED_IMAGE, &[1, 20, 10, 30]));
        expected.extend(op(OP_SAMPLED_IMAGE, &[1, 21, 11, 30]));
        assert_eq!(complete_non_uniform_spirv(&module(true)), expected);
    }
}
