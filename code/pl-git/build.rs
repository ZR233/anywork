fn main() {
    println!("cargo:rerun-if-env-changed=LIBGIT2_NO_VENDOR");
    if std::env::var_os("LIBGIT2_NO_VENDOR").is_some_and(|value| value != "0") {
        panic!("pl-git requires vendored libgit2, unset LIBGIT2_NO_VENDOR");
    }
}
