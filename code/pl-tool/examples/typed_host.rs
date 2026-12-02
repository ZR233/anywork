//! Host registration examples; executable behavior is exercised in `typed_binding`.
#[path = "support/typed_authors.rs"]
mod authors;

fn main() -> Result<(), pl_tool::binding::BindingError> {
    let add = authors::register_add(10)?;
    let lua = pl_tool::lua::LuaTool::new().registration()?;
    println!("{add:?}\n{lua:?}");
    Ok(())
}
