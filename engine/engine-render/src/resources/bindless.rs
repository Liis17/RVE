//! Общие таблицы текстур и материалов: bindless-путь set 1.
//!
//! Все материалы читают один набор дескрипторов: массив текстур, sampler и SSBO записей
//! `RveMaterialRecord` (`bindless_material.glsl`). Место в таблице принадлежит [`Texture`] или
//! [`GpuMaterial`] и освобождается их `Drop`, то есть после `RetireQueue`: пока кадр может
//! читать дескриптор или запись, место не выдаётся повторно.

use crate::bindless_shader::BINDLESS_TEXTURE_CAPACITY;
use crate::*;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Записей материалов в SSBO.
pub(crate) const BINDLESS_MATERIAL_CAPACITY: u32 = 16_384;
/// Текстур в записи: 7 карт Lit, 8 пользовательских и резервное слово.
pub(crate) const RECORD_TEXTURES: usize = 16;
/// `RveMaterialRecord` в std430: uniform-данные обычного пути и индексы текстур.
pub(crate) const MATERIAL_RECORD_SIZE: usize =
    MATERIAL_UNIFORMS_SIZE + USER_MATERIAL_WITH_UV_SIZE + RECORD_TEXTURES * size_of::<u32>();
pub(crate) const MATERIAL_TABLE_SIZE: usize =
    BINDLESS_MATERIAL_CAPACITY as usize * MATERIAL_RECORD_SIZE;

/// Место таблицы и его поколение: освобождённое место не путается с выданным заново.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SlotId {
    pub(crate) index: u32,
    generation: u32,
}

/// Распределитель мест таблицы фиксированного размера.
pub(crate) struct SlotAllocator {
    capacity: u32,
    /// Поколение каждого когда-либо выданного места; у занятого места оно совпадает со `SlotId`.
    generations: Vec<u32>,
    free: Vec<u32>,
}

impl SlotAllocator {
    pub(crate) fn new(capacity: u32) -> Self {
        Self {
            capacity,
            generations: Vec::new(),
            free: Vec::new(),
        }
    }

    /// `None`, если заняты все места.
    pub(crate) fn allocate(&mut self) -> Option<SlotId> {
        let index = match self.free.pop() {
            Some(index) => index,
            None if (self.generations.len() as u32) < self.capacity => {
                self.generations.push(0);
                self.generations.len() as u32 - 1
            }
            None => return None,
        };
        Some(SlotId {
            index,
            generation: self.generations[index as usize],
        })
    }

    /// Возвращает место; устаревший `SlotId` ничего не освобождает и даёт `false`.
    pub(crate) fn release(&mut self, slot: SlotId) -> bool {
        match self.generations.get_mut(slot.index as usize) {
            Some(generation) if *generation == slot.generation => {
                *generation = generation.wrapping_add(1);
                self.free.push(slot.index);
                true
            }
            _ => false,
        }
    }
}

/// Распределитель, общий для таблицы и владельцев её мест.
#[derive(Clone)]
pub(crate) struct SlotTable(Arc<Mutex<SlotAllocator>>);

impl SlotTable {
    pub(crate) fn allocate_texture(&self) -> Result<BindlessSlot, RenderError> {
        self.allocate().ok_or_else(|| {
            RenderError::InvalidTexture(format!(
                "одновременно поддерживается не более {BINDLESS_TEXTURE_CAPACITY} текстур, включая встроенные"
            ))
        })
    }

    pub(crate) fn new(capacity: u32) -> Self {
        Self(Arc::new(Mutex::new(SlotAllocator::new(capacity))))
    }

    pub(crate) fn allocate(&self) -> Option<BindlessSlot> {
        let id = self.lock().allocate()?;
        Some(BindlessSlot {
            table: self.clone(),
            id,
        })
    }

    fn lock(&self) -> MutexGuard<'_, SlotAllocator> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Занятое место таблицы; возвращается при уничтожении владельца.
pub(crate) struct BindlessSlot {
    table: SlotTable,
    id: SlotId,
}

impl BindlessSlot {
    pub(crate) fn index(&self) -> u32 {
        self.id.index
    }
}

impl Drop for BindlessSlot {
    fn drop(&mut self) {
        self.table.lock().release(self.id);
    }
}

/// Набор дескрипторов, общий для всех материалов, и распределение мест в нём.
pub(crate) struct BindlessMaterials {
    device: ash::Device,
    // Пул уничтожается раньше буфера, на который ссылается его набор.
    _pool: OwnedDescriptorPool,
    pub(crate) set: vk::DescriptorSet,
    records: HostBuffer,
    textures: SlotTable,
    materials: SlotTable,
}

impl BindlessMaterials {
    pub(crate) fn new(
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        layout: vk::DescriptorSetLayout,
        sampler: vk::Sampler,
    ) -> Result<Self, RenderError> {
        let records = HostBuffer::new_empty(
            instance,
            device,
            physical_device,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            MATERIAL_TABLE_SIZE,
        )?;
        let pool_sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(BINDLESS_TEXTURE_CAPACITY),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLER)
                .descriptor_count(1),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1),
        ];
        let pool = OwnedDescriptorPool::new(
            device,
            &vk::DescriptorPoolCreateInfo::default()
                .flags(vk::DescriptorPoolCreateFlags::UPDATE_AFTER_BIND)
                .max_sets(1)
                .pool_sizes(&pool_sizes),
        )?;
        let layouts = [layout];
        let allocate_info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(pool.handle)
            .set_layouts(&layouts);
        // SAFETY: the update-after-bind pool was sized for one set of this layout.
        let set = unsafe { device.allocate_descriptor_sets(&allocate_info) }?
            .into_iter()
            .next()
            .ok_or(RenderError::InvalidState(
                "не создан bindless descriptor set",
            ))?;
        let sampler_info = [vk::DescriptorImageInfo::default().sampler(sampler)];
        let buffer_info = [vk::DescriptorBufferInfo::default()
            .buffer(records.buffer)
            .range(MATERIAL_TABLE_SIZE as vk::DeviceSize)];
        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&sampler_info),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(2)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&buffer_info),
        ];
        // SAFETY: no command buffer has bound the new set yet; the sampler and buffer outlive it.
        unsafe { device.update_descriptor_sets(&writes, &[]) };
        Ok(Self {
            device: device.clone(),
            _pool: pool,
            set,
            records,
            textures: SlotTable::new(BINDLESS_TEXTURE_CAPACITY),
            materials: SlotTable::new(BINDLESS_MATERIAL_CAPACITY),
        })
    }

    pub(crate) fn allocate_texture(&self) -> Result<BindlessSlot, RenderError> {
        self.textures.allocate_texture()
    }

    /// Записывает дескриптор только что выданного места.
    pub(crate) fn write_texture(&self, slot: &BindlessSlot, view: vk::ImageView) {
        let image_info = [vk::DescriptorImageInfo::default()
            .image_view(view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let writes = [vk::WriteDescriptorSet::default()
            .dst_set(self.set)
            .dst_binding(0)
            .dst_array_element(slot.index())
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .image_info(&image_info)];
        // SAFETY: the binding allows updates of unused descriptors while frames are pending, and a
        // slot is reused only after every frame that could read it has completed.
        unsafe { self.device.update_descriptor_sets(&writes, &[]) };
    }

    /// Выдаёт место материала и заполняет его запись.
    pub(crate) fn create_material(
        &self,
        record: &[u8; MATERIAL_RECORD_SIZE],
    ) -> Result<BindlessSlot, RenderError> {
        let slot = self.materials.allocate().ok_or_else(|| {
            RenderError::InvalidMaterial(format!(
                "одновременно поддерживается не более {BINDLESS_MATERIAL_CAPACITY} материалов, включая встроенный и материалы карточек растительности"
            ))
        })?;
        // The coherent write touches only this record, which no pending frame reads.
        self.records
            .write_at(slot.index() as usize * MATERIAL_RECORD_SIZE, record)?;
        Ok(slot)
    }
}

/// Layout set 1 bindless-пути. Флаги нужны только массиву текстур: sampler и SSBO пишутся один
/// раз до первого кадра.
pub(crate) fn create_bindless_set_layout(
    device: &ash::Device,
) -> Result<vk::DescriptorSetLayout, RenderError> {
    let bindings = [
        (vk::DescriptorType::SAMPLED_IMAGE, BINDLESS_TEXTURE_CAPACITY),
        (vk::DescriptorType::SAMPLER, 1),
        (vk::DescriptorType::STORAGE_BUFFER, 1),
    ];
    let mut binding = 0;
    let bindings = bindings.map(|(ty, count)| {
        let layout = vk::DescriptorSetLayoutBinding::default()
            .binding(binding)
            .descriptor_type(ty)
            .descriptor_count(count)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT);
        binding += 1;
        layout
    });
    let flags = [
        vk::DescriptorBindingFlags::UPDATE_AFTER_BIND
            | vk::DescriptorBindingFlags::PARTIALLY_BOUND
            | vk::DescriptorBindingFlags::UPDATE_UNUSED_WHILE_PENDING,
        vk::DescriptorBindingFlags::empty(),
        vk::DescriptorBindingFlags::empty(),
    ];
    let mut flags_info =
        vk::DescriptorSetLayoutBindingFlagsCreateInfo::default().binding_flags(&flags);
    let info = vk::DescriptorSetLayoutCreateInfo::default()
        .flags(vk::DescriptorSetLayoutCreateFlags::UPDATE_AFTER_BIND_POOL)
        .bindings(&bindings)
        .push_next(&mut flags_info);
    // SAFETY: device selection checked the descriptor indexing features and limits; the bindings
    // match bindless_material.glsl.
    Ok(unsafe { device.create_descriptor_set_layout(&info, None) }?)
}

/// Запись материала: те же байты, что в uniform-буферах обычного пути, и индексы текстур.
pub(crate) fn material_record_bytes(
    material: &Material,
    textures: [u32; RECORD_TEXTURES],
    reconstruct_z: bool,
) -> [u8; MATERIAL_RECORD_SIZE] {
    let mut bytes = [0; MATERIAL_RECORD_SIZE];
    let (uniforms, rest) = bytes.split_at_mut(MATERIAL_UNIFORMS_SIZE);
    let (user, indices) = rest.split_at_mut(USER_MATERIAL_WITH_UV_SIZE);
    uniforms.copy_from_slice(&lit_uniform_bytes(material, reconstruct_z));
    user.copy_from_slice(&user_material_uniform_bytes(material));
    for (target, index) in indices.as_chunks_mut::<4>().0.iter_mut().zip(textures) {
        *target = index.to_ne_bytes();
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocator_reports_exhaustion_and_reuses_released_slots_with_a_new_generation() {
        let mut slots = SlotAllocator::new(2);
        let first = slots.allocate().unwrap();
        let second = slots.allocate().unwrap();
        assert_eq!([first.index, second.index], [0, 1]);
        assert_eq!(slots.allocate(), None);

        assert!(slots.release(first));
        let reused = slots.allocate().unwrap();
        assert_eq!(reused.index, first.index);
        assert_ne!(reused, first);
        // Устаревший владелец не освобождает место нового.
        assert!(!slots.release(first));
        assert_eq!(slots.allocate(), None);
        assert!(slots.release(reused));
        assert!(!slots.release(reused));
    }

    #[test]
    fn slot_returns_only_when_its_last_owner_is_dropped() {
        let table = SlotTable::new(1);
        // Материал держит текстуру через Arc, пока сам ждёт в RetireQueue.
        let texture = Arc::new(table.allocate().unwrap());
        let retired_material = Arc::clone(&texture);
        drop(texture);
        assert!(table.allocate().is_none());
        drop(retired_material);
        assert_eq!(table.allocate().unwrap().index(), 0);
    }

    #[test]
    fn slot_of_a_failed_creation_is_rolled_back() {
        let table = SlotTable::new(1);
        let create = |fail: bool| -> Result<BindlessSlot, RenderError> {
            let slot = table.allocate().ok_or(RenderError::InvalidState("full"))?;
            if fail {
                return Err(RenderError::InvalidState("upload"));
            }
            Ok(slot)
        };
        assert!(matches!(
            create(true),
            Err(RenderError::InvalidState("upload"))
        ));
        assert!(create(false).is_ok());
    }

    #[test]
    fn record_keeps_uniform_bytes_and_appends_texture_indices() {
        let mut material = Material {
            base_color: [0.25, 0.5, 0.75],
            normal_scale: 0.5,
            alpha_mode: AlphaMode::Mask { cutoff: 0.3 },
            ..Material::default()
        };
        material.user_values[15] = [1.0, 2.0, 3.0, 4.0];
        let textures = std::array::from_fn(|index| BINDLESS_TEXTURE_CAPACITY - 1 - index as u32);
        let record = material_record_bytes(&material, textures, false);
        assert_eq!(
            &material_record_bytes(&material, textures, true)[28..32],
            &2f32.to_ne_bytes()
        );
        assert_eq!(record.len(), 448);
        assert_eq!(MATERIAL_TABLE_SIZE, 16_384 * 448);
        assert_eq!(record[..96], material_uniform_bytes(&material));
        assert_eq!(record[96..384], user_material_uniform_bytes(&material));
        for (bytes, index) in record[384..].as_chunks::<4>().0.iter().zip(textures) {
            assert_eq!(u32::from_ne_bytes(*bytes), index);
        }
    }

    #[test]
    fn shader_record_matches_the_written_layout() {
        let source = format!(
            "#version 450\n{}\nlayout(location = 0) out vec4 color;\nvoid main() {{ color = \
             rve_bindless_sample(RVE_USER_TEXTURE7, vec2(0.0), 0.0) * RVE_MATERIAL.base_color; }}",
            include_str!("../../shaders/bindless_material.glsl")
        );
        let module = naga::front::glsl::Frontend::default()
            .parse(
                &naga::front::glsl::Options::from(naga::ShaderStage::Fragment),
                &source,
            )
            .unwrap();
        let (_, record) = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("RveMaterialRecord"))
            .unwrap();
        let naga::TypeInner::Struct { members, span } = &record.inner else {
            panic!("record is not a struct");
        };
        assert_eq!(*span as usize, MATERIAL_RECORD_SIZE);
        let offset = |name: &str| {
            members
                .iter()
                .find(|member| member.name.as_deref() == Some(name))
                .unwrap()
                .offset as usize
        };
        assert_eq!(offset("rve_user_values"), MATERIAL_UNIFORMS_SIZE);
        assert_eq!(
            offset("uv_scales"),
            MATERIAL_UNIFORMS_SIZE + USER_MATERIAL_UNIFORMS_SIZE
        );
        assert_eq!(
            offset("rve_textures"),
            MATERIAL_UNIFORMS_SIZE + USER_MATERIAL_WITH_UV_SIZE
        );
    }
}
