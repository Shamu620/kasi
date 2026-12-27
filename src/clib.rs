//! The C standard library by name: what each header offers, so names are suggested before the
//! header is there and the #include is written for you.
use crate::buffer::{Buffer, is_word};
use crate::complete::Kind;
use crate::syntax::{TYPES_C, Tok, lex, State};

/// "()" marks functions. Types are in small letters, the rest are constants.
const C: &[(&str, &str)] = &[
    ("stdio.h", "printf() scanf() puts() putchar() getchar() fgets() fputs() fopen() fclose() fprintf() fscanf() sprintf() snprintf() sscanf() fread() fwrite() fgetc() fputc() getc() putc() ungetc() fseek() ftell() rewind() feof() ferror() clearerr() fflush() perror() remove() rename() tmpfile() setvbuf() vprintf() vfprintf() vsnprintf() freopen() fgetpos() fsetpos() FILE EOF stdin stdout stderr BUFSIZ SEEK_SET SEEK_CUR SEEK_END"),
    ("stdlib.h", "malloc() calloc() realloc() free() exit() atexit() abort() atoi() atol() atoll() atof() strtol() strtoll() strtoul() strtoull() strtod() strtof() rand() srand() qsort() bsearch() abs() labs() llabs() div() ldiv() system() getenv() EXIT_SUCCESS EXIT_FAILURE RAND_MAX"),
    ("string.h", "strlen() strcpy() strncpy() strcat() strncat() strcmp() strncmp() strchr() strrchr() strstr() strtok() strspn() strcspn() strpbrk() strcoll() strerror() strdup() memcpy() memmove() memset() memcmp() memchr()"),
    ("stdbool.h", "bool true false"),
    ("stdint.h", "int8_t int16_t int32_t int64_t uint8_t uint16_t uint32_t uint64_t intptr_t uintptr_t intmax_t uintmax_t INT8_MAX INT8_MIN INT16_MAX INT16_MIN INT32_MAX INT32_MIN INT64_MAX INT64_MIN UINT8_MAX UINT16_MAX UINT32_MAX UINT64_MAX SIZE_MAX"),
    ("math.h", "sqrt() pow() fabs() ceil() floor() round() trunc() lround() fmod() sin() cos() tan() asin() acos() atan() atan2() sinh() cosh() tanh() exp() exp2() log() log2() log10() cbrt() hypot() fmax() fmin() modf() ldexp() frexp() isnan() isinf() sqrtf() powf() fabsf() M_PI M_E INFINITY NAN HUGE_VAL"),
    ("ctype.h", "isalpha() isdigit() isalnum() isspace() isupper() islower() ispunct() isprint() iscntrl() isxdigit() isgraph() isblank() toupper() tolower()"),
    ("time.h", "time() clock() difftime() mktime() localtime() gmtime() strftime() ctime() asctime() time_t clock_t CLOCKS_PER_SEC"),
    ("limits.h", "INT_MAX INT_MIN UINT_MAX LONG_MAX LONG_MIN ULONG_MAX LLONG_MAX LLONG_MIN ULLONG_MAX CHAR_MAX CHAR_MIN UCHAR_MAX SHRT_MAX SHRT_MIN USHRT_MAX CHAR_BIT"),
    ("float.h", "FLT_MAX FLT_MIN FLT_EPSILON DBL_MAX DBL_MIN DBL_EPSILON DBL_DIG FLT_DIG LDBL_MAX"),
    ("stddef.h", "NULL size_t ptrdiff_t offsetof()"),
    ("stdarg.h", "va_list va_start() va_arg() va_end() va_copy()"),
    ("assert.h", "assert() static_assert()"),
    ("errno.h", "errno ENOENT EACCES ENOMEM EINVAL EDOM ERANGE"),
    ("signal.h", "signal() raise() sig_atomic_t SIGINT SIGTERM SIGSEGV SIGABRT SIGFPE"),
    ("setjmp.h", "setjmp() longjmp() jmp_buf"),
    ("locale.h", "setlocale() localeconv() LC_ALL LC_NUMERIC"),
    ("inttypes.h", "PRId64 PRIu64 PRId32 PRIu32 PRIx64 SCNd64 SCNu64 imaxabs()"),
    ("wchar.h", "wprintf() wscanf() wcslen() wcscpy() wcscmp() wcscat() fgetws() fputws() wchar_t wint_t WEOF"),
    ("wctype.h", "iswalpha() iswdigit() iswspace() towupper() towlower()"),
    ("complex.h", "cabs() creal() cimag() cexp() csqrt()"),
    ("fenv.h", "fesetround() fegetround() feclearexcept() fetestexcept()"),
    ("threads.h", "thrd_create() thrd_join() mtx_init() mtx_lock() mtx_unlock() mtx_destroy() thrd_t mtx_t"),
    ("stdatomic.h", "atomic_int atomic_bool atomic_load() atomic_store() atomic_fetch_add() atomic_init()"),
    ("uchar.h", "char16_t char32_t"),
    ("unistd.h", "sleep() usleep() getpid() getcwd()"),
];
pub fn headers() -> impl Iterator<Item = &'static str> {
    C.iter().map(|c| c.0)
}
/// (header, name, what it is)
pub fn names() -> impl Iterator<Item = (&'static str, &'static str, Kind)> {
    C.iter().flat_map(|(h, list)| {
        list.split(' ').map(move |n| match n.strip_suffix("()") {
            Some(f) => (*h, f, Kind::Func),
            None if n.ends_with("_t") || matches!(n, "bool" | "FILE" | "va_list" | "jmp_buf" | "atomic_int" | "atomic_bool") => (*h, n, Kind::Type),
            None => (*h, n, Kind::Const),
        })
    })
}
/// Whether the headers that are there already bring a name from `header`.
pub fn covered(have: &[String], header: &str, name: &str) -> bool {
    let with = |hs: &[&str]| have.iter().any(|h| hs.contains(&h.as_str()));
    // In C++ <cstdio> is stdio.h.
    let new = format!("c{}", header.trim_end_matches(".h"));
    with(&[header, &new, "bits/stdc++.h"])
        || match name {
            "NULL" => with(&["stdio.h", "stdlib.h", "string.h", "time.h", "locale.h", "wchar.h"]),
            "size_t" => with(&["stdio.h", "stdlib.h", "string.h", "time.h", "wchar.h", "uchar.h"]),
            "wchar_t" => with(&["stddef.h", "stdlib.h"]),
            _ if header == "stdint.h" => with(&["inttypes.h", "stdatomic.h"]),
            _ => false,
        }
}

/// The #include lines of a file, whether it says "using namespace std", and how to add one more.
pub struct Includes {
    pub have: Vec<String>,
    pub using: bool,
    /// The line a new one goes on, and what follows it.
    pub at: usize,
    pub gap: &'static str,
}
pub fn includes(b: &Buffer) -> Includes {
    let (mut have, mut last, mut using) = (vec![], None, false);
    // A comment at the very top (name, date, what it does) stays on top.
    let (mut top, mut in_top, mut state) = (0, true, State::Code);
    for l in 0..b.lines().min(400) {
        let text = b.line_text(l);
        let t = text.trim();
        if in_top {
            let c: Vec<char> = text.chars().collect();
            let (spans, next) = lex(&c, &state, true);
            state = next;
            if !t.is_empty() && spans.iter().all(|s| s.tok == Tok::Comment) { top = l + 1 } else if !t.is_empty() { in_top = false }
        }
        if let Some(h) = t.strip_prefix('#').map(str::trim_start).and_then(|t| t.strip_prefix("include")) {
            let h = h.trim_start();
            let end = if h.starts_with('<') { '>' } else { '"' };
            have.push(h.get(1..).unwrap_or("").split(end).next().unwrap_or("").to_string());
            last = Some(l);
        }
        using |= t.starts_with("using namespace std;");
    }
    let at = last.map_or(top, |l: usize| l + 1);
    let gap = if last.is_none() && !b.line_text(at).trim().is_empty() { "\n" } else { "" };
    Includes { have, using, at, gap }
}
/// The text that adds a header, and where it goes. Works even below a last line without a newline.
pub fn add(b: &Buffer, inc: &Includes, header: &str) -> (usize, String) {
    if inc.at >= b.lines() {
        return (b.len(), format!("\n#include <{header}>"));
    }
    (b.line_start(inc.at), format!("#include <{header}>\n{}", inc.gap))
}

/// A library name was just finished at `end` by typing `next`. The header it still needs, if any.
/// Says nothing when the name may be the user's own.
pub fn missing(b: &Buffer, end: usize, next: Option<char>, cpp: bool) -> Option<&'static str> {
    let (a, z) = b.word_at(end);
    if z != end || a == end {
        return None;
    }
    let w = b.slice(a, end);
    let inc;
    let header = if cpp {
        // Only what is clearly meant: std::name.
        if a < 5 || b.slice(a - 5, a) != "std::" {
            return None;
        }
        let h = crate::complete::std_header(&w)?;
        inc = includes(b);
        if inc.have.iter().any(|x| x == h || x == "bits/stdc++.h") {
            return None;
        }
        h
    } else {
        let (h, _, kind) = names().find(|n| n.1 == w)?;
        if kind == Kind::Func && next != Some('(') {
            return None;
        }
        let ls = b.line_start(b.line_of(a));
        let head = b.slice(ls, a);
        if head.trim_start().starts_with('#') || head.trim_end().ends_with(['.']) || head.ends_with("->") {
            return None;
        }
        if kind == Kind::Func {
            // "int pow(" and "char *strdup(" declare a function of the user's own.
            let before = head.trim_end();
            let star = before.ends_with('*');
            let before = before.trim_end_matches(['*', ' ']);
            let word: String = before.chars().rev().take_while(|c| is_word(*c)).collect::<Vec<_>>().into_iter().rev().collect();
            let type_like = TYPES_C.contains(&word.as_str()) || word.ends_with("_t") || matches!(word.as_str(), "const" | "static" | "extern" | "inline");
            let statement = matches!(word.as_str(), "return" | "else" | "do" | "case" | "sizeof");
            if !word.is_empty() && !statement && (!star || type_like) || before.ends_with("struct") {
                return None;
            }
        }
        inc = includes(b);
        if covered(&inc.have, h, &w) {
            return None;
        }
        h
    };
    // Used before without the header: it was left out on purpose, or it is the user's own name.
    let elsewhere = b.find_all(&w, true, true).into_iter().any(|x| x.0 != a);
    (!elsewhere).then_some(header)
}
