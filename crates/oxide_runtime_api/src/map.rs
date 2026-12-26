use std::collections::HashMap;

use oxide_types::value::JsValue;

use crate::set::SetKey;

/// Map 内部槽表：`slots` 按插入序存放槽（`None` = 空槽，键已删除且未重加），
/// `index` 是活键到槽下标的辅助索引（只索引活槽）。
///
/// 语义对齐规范 `[[MapData]]` List + `~empty~` 空槽：删除原位留洞、后续槽
/// 不左移，重加/新增键追加 List 末尾。活扫（forEach、迭代器）跳空槽且每轮
/// 重读总槽数，故"删当前键后重加"在末尾再访问、"删未来键"跳过、"新增键"
/// 在末尾被访问。
///
/// 不变式：`index` 与 `slots` 活槽一一对应，remove/clear 同步除名。
pub struct MapInner {
    slots: Vec<Option<(SetKey, JsValue)>>,
    index: HashMap<SetKey, usize>,
}

impl MapInner {
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            index: HashMap::new(),
        }
    }

    /// 活表条目数（规范 SetDataSize 口径，空槽不计）。
    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// 活表是否为空（空槽不计）。
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// 总槽数（含空槽）：活扫的重读口径，每轮重读以捕获迭代期追加。
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// 读槽：`None` 为空槽，`Some` 为活条目。
    pub fn slot(&self, i: usize) -> Option<(SetKey, JsValue)> {
        self.slots.get(i).copied().flatten()
    }

    /// 活条目按插入序迭代（空槽不产边、不入枚举）。
    pub fn iter(&self) -> impl Iterator<Item = (SetKey, JsValue)> + '_ {
        self.slots.iter().filter_map(|slot| *slot)
    }

    pub fn get(&self, key: &SetKey) -> Option<JsValue> {
        self.index
            .get(key)
            .map(|&i| self.slots[i].as_ref().expect("辅助索引指向活槽").1)
    }

    pub fn get_mut(&mut self, key: &SetKey) -> Option<&mut JsValue> {
        let i = *self.index.get(key)?;
        self.slots[i].as_mut().map(|entry| &mut entry.1)
    }

    /// 活槽原位更值（保留原键位，如 -0/+0 区分不丢）；缺失末尾追加。
    pub fn insert(&mut self, key: SetKey, value: JsValue) {
        match self.index.get(&key) {
            Some(&i) => self.slots[i].as_mut().expect("辅助索引指向活槽").1 = value,
            None => {
                self.index.insert(key, self.slots.len());
                self.slots.push(Some((key, value)));
            }
        }
    }

    /// 删除 = 置洞：槽原位留空槽（不左移），辅助索引同步除名。
    pub fn remove(&mut self, key: &SetKey) -> bool {
        let Some(i) = self.index.remove(key) else {
            return false;
        };
        self.slots[i] = None;
        true
    }

    pub fn contains(&self, key: &SetKey) -> bool {
        self.index.contains_key(key)
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        self.index.clear();
    }

    /// 槽表容量（GC 字节账目口径）。
    pub fn slot_capacity(&self) -> usize {
        self.slots.capacity()
    }

    /// 辅助索引容量（GC 字节账目口径）。
    pub fn index_capacity(&self) -> usize {
        self.index.capacity()
    }
}

impl Default for MapInner {
    fn default() -> Self {
        Self::new()
    }
}
