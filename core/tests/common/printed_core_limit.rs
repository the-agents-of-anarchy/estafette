/// The line of a shell script that becomes a program which prints the soft and the hard core limit it inherited, in bytes.
pub const PRINTS_ITS_CORE_LIMIT: &str =
    "exec python3 -I -c 'import resource; print(*resource.getrlimit(resource.RLIMIT_CORE))'";
