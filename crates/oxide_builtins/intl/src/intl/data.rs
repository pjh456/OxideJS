//! ICU4X 数据嵌入与线程局部访问。
//!
//! blob 由 `icu4x-datagen --markers all --locales full --format blob` 从 CLDR 49
//! 生成（`third_party/icu4x/intl.blob`，postcard 格式）。每个线程首次访问时反序列化
//! 一份 `BlobDataProvider`，locale 规范化器与支持域集合从中惰性构建。

use std::collections::BTreeSet;

use icu::locale::{Locale, LocaleCanonicalizer, LocaleExpander};
use icu::time::provider::iana::TimezoneIdentifiersIanaCoreV1;
use icu_experimental::dimension::provider::currency::displayname::CurrencyDisplaynameV1;
use icu_experimental::measure::provider::UnitsIdV1;
use icu_locale_fallback::provider::LocaleLikelySubtagsLanguageV1;
use icu_provider::buf::AsDeserializingBufferProvider;
use icu_provider::prelude::*;
use icu_provider::{DataMarker, IterableDynamicDataProvider};
use icu_provider_blob::BlobDataProvider;

/// 嵌入的 CLDR 49 blob，`&'static` 供 `try_new_from_static_blob` 直接借用。
static INTL_BLOB: &[u8] = include_bytes!("../../../../../third_party/icu4x/intl.blob");

thread_local! {
    static PROVIDER: BlobDataProvider = BlobDataProvider::try_new_from_static_blob(INTL_BLOB)
        .expect("embedded CLDR 49 blob must deserialize");


    /// locale 规范化器：别名、likely subtags（language / script-region / extended）
    /// 四类数据齐备才能跑完整 UTS35 规范化。
    static CANONICALIZER: LocaleCanonicalizer<LocaleExpander> = PROVIDER.with(|p| {
        let dp = p.as_deserializing();
        LocaleCanonicalizer::try_new_extended_unstable(&dp)
            .expect("embedded blob must supply locale canonicalizer data")
    });

    /// 支持域语言集合：从 likely-subtags language 数据的三张 map 的键取语言子标签。
    static SUPPORTED_LANGUAGES: BTreeSet<String> = PROVIDER.with(|p| {
        let dp = p.as_deserializing();
        let payload: DataPayload<LocaleLikelySubtagsLanguageV1> = dp
            .load(Default::default())
            .expect("embedded blob must supply likely-subtags language data")
            .payload;
        let data = payload.get();
        let mut set = BTreeSet::new();
        for (key, _) in data.language.iter() {
            set.insert(key.try_into_tinystr().expect("language key must be ascii").to_string());
        }
        for (key, _) in data.language_script.iter() {
            set.insert(key.0.try_into_tinystr().expect("language key must be ascii").to_string());
        }
        for (key, _) in data.language_region.iter() {
            set.insert(key.0.try_into_tinystr().expect("language key must be ascii").to_string());
        }
        set
    });

    /// `Intl.supportedValuesOf("currency")`：blob 中 currency 显示名的货币代码集合。
    static CURRENCY_CODES: Vec<String> = PROVIDER.with(|p| {
        let ids = p
            .iter_ids_for_marker(CurrencyDisplaynameV1::INFO)
            .expect("embedded blob must supply currency display names");
        let mut set = BTreeSet::new();
        for id in ids {
            let s = id.to_string();
            if let Some((_, code)) = s.split_once('/') {
                set.insert(code.to_string());
            }
        }
        set.into_iter().collect()
    });

    /// `Intl.supportedValuesOf("timeZone")`：IANA core 时区标识符集合。
    static TIMEZONES: Vec<String> = PROVIDER.with(|p| {
        let dp = p.as_deserializing();
        let payload: DataPayload<TimezoneIdentifiersIanaCoreV1> = dp
            .load(Default::default())
            .expect("embedded blob must supply IANA timezone identifiers")
            .payload;
        let mut set = BTreeSet::new();
        for (key, _) in payload.get().map.iter() {
            set.insert(key);
        }
        set.into_iter().collect()
    });

    /// blob 支持的小数数字系统集合（DecimalDigitsV1 属性中的数字系统码）。
    static NUMBERING_SYSTEMS: BTreeSet<String> = PROVIDER.with(|p| {
        let ids = p
            .iter_ids_for_marker(icu::decimal::provider::DecimalDigitsV1::INFO)
            .expect("embedded blob must supply decimal digits");
        let mut set = BTreeSet::new();
        for id in ids {
            let s = id.to_string();
            if let Some((_, nu)) = s.split_once('/') {
                set.insert(nu.to_string());
            }
        }
        set
    });

    /// `Intl.supportedValuesOf("unit")`：blob 中 unit 标识符集合。
    static UNITS: Vec<String> = PROVIDER.with(|p| {
        let ids = p.iter_ids_for_marker(UnitsIdV1::INFO).expect("embedded blob must supply unit identifiers");
        let mut set = BTreeSet::new();
        for id in ids {
            let s = id.to_string();
            if let Some((_, unit)) = s.split_once('/') {
                set.insert(unit.to_string());
            }
        }
        set.into_iter().collect()
    });
}

/// 嵌入 blob 的反序列化借用视图：格式化构造器在 `with_blob` 闭包内使用。
pub(crate) type BlobRef<'a> = icu_provider::buf::DeserializingBufferProvider<'a, icu_provider_blob::BlobDataProvider>;

/// 在当前线程的 blob provider 上执行闭包（格式化构造期借用）。
pub(crate) fn with_blob<R>(f: impl FnOnce(BlobRef<'_>) -> R) -> R {
    PROVIDER.with(|p| f(p.as_deserializing()))
}

/// 单个标签的 UTS35 规范化（CLDR 49）。解析失败时退回小写原串，与旧表对未知
/// 形态的透传行为一致（如 `heploc`、`posix`）。
pub fn canonicalize_locale(locale: &str) -> String {
    let mut loc = match Locale::try_from_str(locale) {
        Ok(l) => l,
        Err(_) => return locale.to_ascii_lowercase(),
    };
    CANONICALIZER.with(|c| c.canonicalize(&mut loc));
    loc.to_string()
}

/// 支持域语言集合（小写语言子标签）。`supportedLocalesOf` 据此过滤。
pub fn supported_languages() -> BTreeSet<String> {
    SUPPORTED_LANGUAGES.with(|s| s.clone())
}

/// `Intl.supportedValuesOf("currency")` 数据。
pub fn currency_codes() -> Vec<String> {
    CURRENCY_CODES.with(|v| v.clone())
}

/// `Intl.supportedValuesOf("timeZone")` 数据。
pub fn timezones() -> Vec<String> {
    TIMEZONES.with(|v| v.clone())
}

/// `Intl.supportedValuesOf("unit")` 数据。
pub fn units() -> Vec<String> {
    UNITS.with(|v| v.clone())
}

/// 数字系统是否被 blob 支持（DecimalDigitsV1 有该码的数据）。
pub fn numbering_system_supported(nu: &str) -> bool {
    NUMBERING_SYSTEMS.with(|s| s.contains(nu))
}

/// blob 实际能提供小数符号数据的 locale：完整 locale 优先，失败退回语言子标签。
pub fn blob_locale(locale: &str) -> String {
    PROVIDER.with(|p| {
        let dp = p.as_deserializing();
        if decimal_symbols_ok(&dp, locale) {
            return locale.to_string();
        }
        if let Some((lang, _)) = locale.split_once('-') {
            if decimal_symbols_ok(&dp, lang) {
                return lang.to_string();
            }
        }
        locale.to_string()
    })
}

fn decimal_symbols_ok(dp: &BlobRef<'_>, locale: &str) -> bool {
    let Ok(l) = Locale::try_from_str(locale) else {
        return false;
    };
    let dl = DataLocale::from(l);
    let rsp: Result<DataPayload<icu::decimal::provider::DecimalSymbolsV1>, _> = dp
        .load(DataRequest {
            id: DataIdentifierBorrowed::for_locale(&dl),
            ..Default::default()
        })
        .map(|r| r.payload);
    rsp.is_ok()
}
