fn main() {
    println!("cargo::rustc-check-cfg=cfg(__do_not_set_bit7zfm_release_channel)");
    println!("cargo::rerun-if-env-changed=BIT7ZFM_RELEASE_CHANNEL");

    // Enabling this `cfg` will cause a compile error if the
    // `BIT7ZFM_RELEASE_CHANNEL` env var is not also set (the `env!` below
    // needs it). TLDR: don't set the `cfg` directly, just set the env var
    // (hence the name).
    if std::env::var("BIT7ZFM_RELEASE_CHANNEL").is_ok() {
        println!("cargo::rustc-cfg=__do_not_set_bit7zfm_release_channel");
    }
}
