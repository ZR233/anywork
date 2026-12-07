mod plain;
mod inline_outer {
    mod inner;
}
mod dir_mod;
#[path = "custom_name.rs"]
mod renamed;
#[path = "via_dir"]
mod via_dir;
mod deep {
    mod mid {
        mod leaf;
    }
}
#[cfg(test)]
mod tests {
    fn helper() {}
}
mod events_generated;
include!("included_items.rs");
