//! object_property_suite：对象与属性描述符测试。装箱基元盒（Number/Boolean/
//! Symbol/BigInt）的索引写读回与 arraylike 键写，字符串盒的字符索引与 length
//! 固有属性面、seal/freeze、defineProperty 同值与异值改写、写保护与 delete，
//! Array[Symbol.species] 访问器绑定与派生构造器的实例身份，Object.getOwnPropertyDescriptor
//! 的部分描述符更新与数据/访问器字段，对象字面量的读取、计算键折叠、复合赋值、
//! 自增自减与 spread，以及低 GC 阈值下的执行期收集读回探针。

// 本套件不用 to_str，共享模块的未用导出按目标豁免。
#[allow(dead_code, unused_imports)]
#[path = "../support/mod.rs"]
mod support;

mod boxed_primitive_prop_tests;
mod boxed_string_exotic_tests;
mod class_species_construct_tests;
mod define_property_descriptor_tests;
mod object_boundary_tests;
mod object_tests;
mod property_array_fastpath_tests;
mod property_delete_tests;
mod property_keys_order_tests;
mod property_receiver_tests;
mod property_write_protection_tests;
mod proto_chain_tests;
mod prototype_key_enumeration_tests;
mod proxy_gopd_invariant_tests;
mod session_gc_memory_probe_tests;
