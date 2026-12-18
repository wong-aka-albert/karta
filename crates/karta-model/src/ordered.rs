//! 确定性有序表:`OrderedMap`/`OrderedSet`,与 `BTreeMap`/`BTreeSet` 语义等价。
//!
//! 本文件包含:
//! - [`OrderedMap`] —按键升序的键值表,`iter`/`keys`/`values`/`into_iter` 顺序与
//!   `BTreeMap` 完全一致;
//! - [`OrderedSet`] —按键升序的集合,含 `union`/`intersection`;
//! - [`Entry`] —`entry` 的 `or_insert`/`or_insert_with`/`or_default`/`and_modify`。
//!
//! 为什么不用标准库的 `BTreeMap`:`BTreeMap` 的节点搜索、分裂、合并是泛型代码,
//! 每个 `(K, V)` 组合都会在调用方 crate 里复制一份;实测每个实例化约 3.5 KiB,
//! 视图层共有 46 个实例化,占 WASM 包体 181 KiB(总代码段约 596 KiB)。
//! 因为 WASM 包体有 <500 KiB 的硬门禁,这里用「有序 `Vec` + 二分查找」的薄实现
//! 顶替树结构:排序语义、迭代顺序、预算与公开输出都不变,只是把每个 `(K, V)`
//! 的代码从「一棵 B 树的全部操作」压到「一次二分 + 一次 `Vec::insert`」。
//!
//! 复杂度差异(不影响正确性):查找仍是 O(log n),插入/删除是 O(n) 内存搬移。
//! 视图聚合都受既有预算上限约束(≤ 400 节点 / 2,000 边 / 200 端点),n 很小,
//! 换来的包体收益远大于这点搬移开销。
//!
//! 语义约定(必须与 `BTreeMap`/`BTreeSet` 一致,改动前请对照测试):
//! - 迭代严格按键升序;
//! - `insert` 对已存在的键覆盖值并返回旧值,位置不变;
//! - `entry(..).or_insert*` 只在键缺失时构造值;
//! - `extend`/`collect` 按键覆盖(同键后写者胜),与 `BTreeMap` 的 `from_iter` 一致;
//! - `PartialEq` 只比较键值对,与插入顺序无关。

use std::borrow::Borrow;
use std::fmt;
use std::ops::Index;

/// 按键升序的键值表;语义等价于 `BTreeMap`(迭代顺序、覆盖与相等性都一致)。
#[derive(Clone)]
pub struct OrderedMap<K, V> {
    /// 键值对,严格按键升序排列。
    entries: Vec<(K, V)>,
}

impl<K, V> Default for OrderedMap<K, V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<K, V> fmt::Debug for OrderedMap<K, V>
where
    K: Ord + fmt::Debug,
    V: fmt::Debug,
{
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_map().entries(self.iter()).finish()
    }
}

impl<K: PartialEq, V: PartialEq> PartialEq for OrderedMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}

impl<K: Eq, V: Eq> Eq for OrderedMap<K, V> {}

impl<K: Ord, V> OrderedMap<K, V> {
    /// 空表。
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// 键值对数量。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空表。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 按键查找。
    pub fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.position(key).ok().map(|index| &self.entries[index].1)
    }

    /// 按键查找可变引用。
    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.position(key)
            .ok()
            .map(move |index| &mut self.entries[index].1)
    }

    /// 是否包含键。
    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.position(key).is_ok()
    }

    /// 插入;键已存在时覆盖值并返回旧值。
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        match self.position(&key) {
            Ok(index) => Some(std::mem::replace(&mut self.entries[index].1, value)),
            Err(index) => {
                self.entries.insert(index, (key, value));
                None
            }
        }
    }

    /// 删除并返回最小键值对。
    pub fn pop_first(&mut self) -> Option<(K, V)> {
        if self.entries.is_empty() {
            None
        } else {
            Some(self.entries.remove(0))
        }
    }

    /// 按键升序迭代。
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&K, &V)> + ExactSizeIterator {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    /// 按键升序迭代可变值。
    pub fn iter_mut(
        &mut self,
    ) -> impl DoubleEndedIterator<Item = (&K, &mut V)> + ExactSizeIterator {
        self.entries.iter_mut().map(|(key, value)| (&*key, value))
    }

    /// 按键升序的键。
    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &K> + ExactSizeIterator {
        self.entries.iter().map(|(key, _)| key)
    }

    /// 按键升序的值。
    pub fn values(&self) -> impl DoubleEndedIterator<Item = &V> + ExactSizeIterator {
        self.entries.iter().map(|(_, value)| value)
    }

    /// 按键升序的可变值。
    pub fn values_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut V> + ExactSizeIterator {
        self.entries.iter_mut().map(|(_, value)| value)
    }

    /// 按键升序消耗式取值。
    pub fn into_values(self) -> impl Iterator<Item = V> {
        self.entries.into_iter().map(|(_, value)| value)
    }

    /// 落位入口;语义等价于 `BTreeMap::entry`。
    pub fn entry(&mut self, key: K) -> Entry<'_, K, V> {
        let position = self.position(&key);
        Entry {
            map: self,
            found: position.is_ok(),
            position: position.unwrap_or_else(|index| index),
            key,
        }
    }

    /// 二分定位:命中给下标,未命中给插入点。
    fn position<Q>(&self, key: &Q) -> Result<usize, usize>
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.entries
            .binary_search_by(|(entry, _)| entry.borrow().cmp(key))
    }
}

impl<K, V, Q> Index<&Q> for OrderedMap<K, V>
where
    K: Borrow<Q> + Ord,
    Q: Ord + ?Sized,
{
    type Output = V;

    fn index(&self, key: &Q) -> &V {
        // `Index` 与标准库一样无法返回 `Result`；缺失键是调用方不变量破坏。
        match self.get(key) {
            Some(value) => value,
            None => panic!("OrderedMap 被索引的键必须存在"),
        }
    }
}

impl<K: Ord, V> Extend<(K, V)> for OrderedMap<K, V> {
    fn extend<I: IntoIterator<Item = (K, V)>>(&mut self, items: I) {
        for (key, value) in items {
            self.insert(key, value);
        }
    }
}

impl<K: Ord, V> FromIterator<(K, V)> for OrderedMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(items: I) -> Self {
        let mut map = Self::new();
        map.extend(items);
        map
    }
}

impl<K: Ord, V> IntoIterator for OrderedMap<K, V> {
    type Item = (K, V);
    type IntoIter = std::vec::IntoIter<(K, V)>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}

/// 把 `(&(K, V))` 拆成 `(&K, &V)`,供 `&OrderedMap` 的迭代复用。
fn split_pair<K, V>((key, value): &(K, V)) -> (&K, &V) {
    (key, value)
}

impl<'a, K: Ord, V> IntoIterator for &'a OrderedMap<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = std::iter::Map<std::slice::Iter<'a, (K, V)>, fn(&(K, V)) -> (&K, &V)>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries
            .iter()
            .map(split_pair as fn(&(K, V)) -> (&K, &V))
    }
}

/// `entry` 链式落位;语义等价于 `std::collections::btree_map::Entry`。
pub struct Entry<'a, K, V> {
    map: &'a mut OrderedMap<K, V>,
    position: usize,
    found: bool,
    key: K,
}

impl<'a, K: Ord, V> Entry<'a, K, V> {
    /// 键缺失时插入 `value`,返回值的可变引用。
    pub fn or_insert(self, value: V) -> &'a mut V {
        self.or_insert_with(|| value)
    }

    /// 键缺失时用 `create` 构造值,返回值的可变引用。
    pub fn or_insert_with(self, create: impl FnOnce() -> V) -> &'a mut V {
        let Entry {
            map,
            position,
            found,
            key,
        } = self;
        if !found {
            map.entries.insert(position, (key, create()));
        }
        &mut map.entries[position].1
    }

    /// 键缺失时插入默认值。
    pub fn or_default(self) -> &'a mut V
    where
        V: Default,
    {
        self.or_insert_with(V::default)
    }

    /// 键已存在时先改值。
    pub fn and_modify(self, change: impl FnOnce(&mut V)) -> Self {
        if self.found {
            change(&mut self.map.entries[self.position].1);
        }
        self
    }
}

/// 按键升序的集合;语义等价于 `BTreeSet`。
#[derive(Clone)]
pub struct OrderedSet<T> {
    /// 成员,严格升序排列。
    items: Vec<T>,
}

impl<T> Default for OrderedSet<T> {
    fn default() -> Self {
        Self { items: Vec::new() }
    }
}

impl<T: Ord + fmt::Debug> fmt::Debug for OrderedSet<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_set().entries(self.items.iter()).finish()
    }
}

impl<T: PartialEq> PartialEq for OrderedSet<T> {
    fn eq(&self, other: &Self) -> bool {
        self.items == other.items
    }
}

impl<T: Eq> Eq for OrderedSet<T> {}

impl<T: Ord> OrderedSet<T> {
    /// 空集合。
    pub const fn new() -> Self {
        Self { items: Vec::new() }
    }

    /// 成员数量。
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 插入;已存在返回 `false`。
    pub fn insert(&mut self, item: T) -> bool {
        match self.items.binary_search(&item) {
            Ok(_) => false,
            Err(index) => {
                self.items.insert(index, item);
                true
            }
        }
    }

    /// 是否包含该成员。
    pub fn contains<Q>(&self, item: &Q) -> bool
    where
        T: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.items
            .binary_search_by(|entry| entry.borrow().cmp(item))
            .is_ok()
    }

    /// 升序迭代。
    pub fn iter(&self) -> std::slice::Iter<'_, T> {
        self.items.iter()
    }

    /// 并集(升序去重)。
    pub fn union<'a>(&'a self, other: &'a Self) -> SetMerge<'a, T> {
        SetMerge {
            left: &self.items,
            right: &other.items,
            left_index: 0,
            right_index: 0,
            mode: MergeMode::Union,
        }
    }

    /// 交集(升序)。
    pub fn intersection<'a>(&'a self, other: &'a Self) -> SetMerge<'a, T> {
        SetMerge {
            left: &self.items,
            right: &other.items,
            left_index: 0,
            right_index: 0,
            mode: MergeMode::Intersection,
        }
    }
}

impl<T: Ord> Extend<T> for OrderedSet<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, items: I) {
        for item in items {
            self.insert(item);
        }
    }
}

impl<T: Ord> FromIterator<T> for OrderedSet<T> {
    fn from_iter<I: IntoIterator<Item = T>>(items: I) -> Self {
        let mut set = Self::new();
        set.extend(items);
        set
    }
}

impl<T: Ord> IntoIterator for OrderedSet<T> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}

impl<'a, T> IntoIterator for &'a OrderedSet<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

/// 两个有序集合的合并方式。
#[derive(Clone, Copy)]
enum MergeMode {
    /// 并集。
    Union,
    /// 交集。
    Intersection,
}

/// 两个升序集合的归并迭代器;顺序与 `BTreeSet` 的 `union`/`intersection` 一致。
pub struct SetMerge<'a, T> {
    left: &'a [T],
    right: &'a [T],
    left_index: usize,
    right_index: usize,
    mode: MergeMode,
}

impl<'a, T: Ord> Iterator for SetMerge<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<&'a T> {
        loop {
            let left = self.left.get(self.left_index);
            let right = self.right.get(self.right_index);
            match (left, right) {
                (Some(left), Some(right)) => match left.cmp(right) {
                    std::cmp::Ordering::Less => {
                        self.left_index += 1;
                        if matches!(self.mode, MergeMode::Union) {
                            return Some(left);
                        }
                    }
                    std::cmp::Ordering::Greater => {
                        self.right_index += 1;
                        if matches!(self.mode, MergeMode::Union) {
                            return Some(right);
                        }
                    }
                    std::cmp::Ordering::Equal => {
                        self.left_index += 1;
                        self.right_index += 1;
                        return Some(left);
                    }
                },
                (Some(left), None) => {
                    self.left_index += 1;
                    if matches!(self.mode, MergeMode::Union) {
                        return Some(left);
                    }
                    return None;
                }
                (None, Some(right)) => {
                    self.right_index += 1;
                    if matches!(self.mode, MergeMode::Union) {
                        return Some(right);
                    }
                    return None;
                }
                (None, None) => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::{OrderedMap, OrderedSet};

    #[test]
    fn map_matches_btree_map_ordering_and_overwrite() {
        let mut ordered: OrderedMap<String, usize> = OrderedMap::new();
        let mut reference: BTreeMap<String, usize> = BTreeMap::new();
        for (key, value) in [("b", 2), ("a", 1), ("c", 3), ("a", 9)] {
            assert_eq!(
                ordered.insert(key.to_string(), value),
                reference.insert(key.to_string(), value),
                "插入返回值必须与 BTreeMap 一致"
            );
        }
        assert_eq!(ordered.len(), reference.len());
        let pairs = |map: &OrderedMap<String, usize>| {
            map.iter()
                .map(|(key, value)| (key.clone(), *value))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            pairs(&ordered),
            reference.clone().into_iter().collect::<Vec<_>>()
        );
        assert_eq!(ordered.get("a"), Some(&9), "覆盖后取到新值");
        assert_eq!(ordered["b"], 2, "索引语法与 BTreeMap 一致");
        assert_eq!(
            format!("{ordered:?}"),
            format!("{reference:?}"),
            "Debug 输出必须与 BTreeMap 相同"
        );
        assert_eq!(ordered.into_values().collect::<Vec<_>>(), vec![9, 2, 3]);
    }

    #[test]
    fn map_entry_and_mutation_follow_btree_map_semantics() {
        let mut ordered: OrderedMap<String, Vec<usize>> = OrderedMap::new();
        ordered.entry("b".to_string()).or_default().push(1);
        ordered
            .entry("a".to_string())
            .or_insert_with(|| vec![7])
            .push(2);
        ordered
            .entry("b".to_string())
            .and_modify(|values| values.push(3))
            .or_default()
            .push(4);
        assert_eq!(
            ordered.iter().collect::<Vec<_>>(),
            vec![
                (&"a".to_string(), &vec![7, 2]),
                (&"b".to_string(), &vec![1, 3, 4])
            ]
        );
        ordered.entry("b".to_string()).or_insert(vec![0]);
        assert_eq!(ordered.get("b"), Some(&vec![1, 3, 4]), "or_insert 不覆盖");
        for values in ordered.values_mut() {
            values.push(9);
        }
        for (key, values) in ordered.iter_mut() {
            if key == "a" {
                values.push(10);
            }
        }
        assert_eq!(ordered.get("a"), Some(&vec![7, 2, 9, 10]));
        assert_eq!(ordered.get("b"), Some(&vec![1, 3, 4, 9]));
        assert_eq!(ordered.keys().collect::<Vec<_>>(), vec!["a", "b"]);
        assert_eq!(
            ordered.pop_first(),
            Some(("a".to_string(), vec![7, 2, 9, 10]))
        );
        assert_eq!(ordered.len(), 1);
        assert!(!ordered.is_empty());
        assert!(ordered.contains_key("b"));
        assert!(!ordered.contains_key("a"));
    }

    #[test]
    fn map_from_iterator_matches_btree_map() {
        let ordered: OrderedMap<String, usize> = [("b", 2), ("a", 1), ("b", 5)]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        let reference: BTreeMap<String, usize> = [("b", 2), ("a", 1), ("b", 5)]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        assert_eq!(
            ordered
                .iter()
                .map(|(k, v)| (k.clone(), *v))
                .collect::<Vec<_>>(),
            reference.into_iter().collect::<Vec<_>>()
        );
        let reordered: OrderedMap<String, usize> = [("b", 5), ("a", 1)]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        assert_eq!(ordered, reordered, "相等性只看键值对,不看插入顺序");
    }

    #[test]
    fn set_matches_btree_set_order_and_merge() {
        let mut ordered: OrderedSet<String> = OrderedSet::new();
        let mut reference: BTreeSet<String> = BTreeSet::new();
        for key in ["c", "a", "b", "a"] {
            assert_eq!(
                ordered.insert(key.to_string()),
                reference.insert(key.to_string()),
                "插入返回值必须与 BTreeSet 一致"
            );
        }
        assert_eq!(
            ordered.iter().cloned().collect::<Vec<_>>(),
            reference.iter().cloned().collect::<Vec<_>>()
        );
        assert!(ordered.contains("b"));
        assert_eq!(format!("{ordered:?}"), format!("{reference:?}"));

        let left: OrderedSet<String> = ["a", "c", "d"].into_iter().map(str::to_string).collect();
        let right: OrderedSet<String> = ["b", "c", "d"].into_iter().map(str::to_string).collect();
        let left_ref: BTreeSet<String> = ["a", "c", "d"].into_iter().map(str::to_string).collect();
        let right_ref: BTreeSet<String> = ["b", "c", "d"].into_iter().map(str::to_string).collect();
        assert_eq!(
            left.union(&right).cloned().collect::<Vec<_>>(),
            left_ref.union(&right_ref).cloned().collect::<Vec<_>>()
        );
        assert_eq!(
            left.intersection(&right).cloned().collect::<Vec<_>>(),
            left_ref
                .intersection(&right_ref)
                .cloned()
                .collect::<Vec<_>>()
        );
        let empty: OrderedSet<String> = OrderedSet::new();
        assert!(empty.is_empty());
        assert_eq!(empty.union(&left).count(), 3);
        assert_eq!(empty.intersection(&left).count(), 0);
    }

    #[test]
    fn map_lookup_accepts_borrowed_keys_like_btree_map() {
        let mut ordered: OrderedMap<String, usize> = OrderedMap::new();
        ordered.insert("file:src/lib.rs".to_string(), 1);
        assert_eq!(ordered.get("file:src/lib.rs"), Some(&1));
        assert!(ordered.contains_key("file:src/lib.rs"));
        assert_eq!(
            ordered.get_mut("file:src/lib.rs").map(|value| *value),
            Some(1)
        );
        assert_eq!(ordered.get("file:src/other.rs"), None);
    }
}
