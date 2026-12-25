use anyhow::Result;

pub(crate) fn print_json<T: serde::Serialize + ?Sized>(val: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(val)?);
    Ok(())
}
