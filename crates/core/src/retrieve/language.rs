//! Indonesian prompts. The stored word index uses English rules, so `membuka`, `dibuka` and
//! `pembukaan` are three unrelated words to it. When a query is Indonesian, retrieval also compares
//! PostgreSQL's Indonesian word stems, and leaves out words that every sentence has.

/// Common Indonesian function words. PostgreSQL has the stemmer but ships no stop word list.
/// None of them is also a common English or code word.
const FUNCTION_WORDS: &[&str] = &[
    "ada",
    "adalah",
    "agar",
    "akan",
    "aku",
    "anda",
    "apa",
    "apakah",
    "atau",
    "bagaimana",
    "bahwa",
    "banyak",
    "beberapa",
    "begitu",
    "belum",
    "berapa",
    "biar",
    "bisa",
    "boleh",
    "buat",
    "bukan",
    "cara",
    "dalam",
    "dan",
    "dapat",
    "dari",
    "dengan",
    "di",
    "dia",
    "dong",
    "guna",
    "hanya",
    "harus",
    "hingga",
    "ini",
    "itu",
    "jadi",
    "jangan",
    "jika",
    "juga",
    "kalau",
    "kami",
    "kamu",
    "kapan",
    "karena",
    "ke",
    "kenapa",
    "kepada",
    "kita",
    "lagi",
    "lalu",
    "lebih",
    "maka",
    "mana",
    "masih",
    "mau",
    "mengapa",
    "mereka",
    "namun",
    "nya",
    "oleh",
    "pada",
    "para",
    "perlu",
    "pernah",
    "saat",
    "saja",
    "sama",
    "sampai",
    "sangat",
    "satu",
    "saya",
    "sebagai",
    "sebuah",
    "sedang",
    "sekarang",
    "semua",
    "seperti",
    "serta",
    "setelah",
    "setiap",
    "siapa",
    "sudah",
    "supaya",
    "tadi",
    "tanpa",
    "tapi",
    "telah",
    "tentang",
    "tersebut",
    "terus",
    "tetapi",
    "tiap",
    "tidak",
    "tolong",
    "untuk",
    "yaitu",
    "yang",
];

/// Words between spaces, so a path such as `app/ke.py` is one word.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace()
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|word| !word.is_empty())
}

/// A word that every Indonesian sentence has.
pub fn is_function_word(word: &str) -> bool {
    FUNCTION_WORDS
        .binary_search(&word.to_lowercase().as_str())
        .is_ok()
}

/// At least two different function words, and one word in ten. Other texts keep the English rules
/// alone.
pub fn is_indonesian(text: &str) -> bool {
    let total = words(text).count();
    let mut common: Vec<String> = words(text)
        .filter(|word| is_function_word(word))
        .map(str::to_lowercase)
        .collect();
    let often = common.len() * 10 >= total;
    common.sort();
    common.dedup();
    often && common.len() >= 2
}

/// The words of an Indonesian text that say what it is about.
pub fn content_words(text: &str) -> String {
    words(text)
        .filter(|word| !is_function_word(word))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests;
