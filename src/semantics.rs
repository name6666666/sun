use super::ast::*;
use super::ir;


pub fn emit(code: &str) -> Result<ir::Output, String> {
    let sun_block = parse(code).map_err(|e| e.to_string())?;
    let lua_block = transform_block(sun_block);
    Ok(lua_block.to_lua())
}

fn transform_block(block: Node<Block>) -> ir::Block {
    ir::Block::new({
        let vec = Vec::new();
        for top in block.node {
            
        }
        vec
    }, ir::Span { start: block.span.0 as u32, end: block.span.1 as u32 })
}
