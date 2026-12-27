//! Tekken 5 (PlayStation 2, USA, SLUS-21059), converted: the disc's archives read through their index in the packed
//! main program (`archive`, `lz`), fighters (`character`: `nud` meshes, `mif` objects, `skeleton`, `motion`, `helpers`
//! joints, `cloth` physics), arenas (`arena`, `crowd`, `flakes`, `sway`), pictures (`tim2`), written as glb (`glb`);
//! with the feature `cli`, sound and movies (`media`), the arcade games' films and music (`arcade`) and the viewer's
//! server (`server`). Files go through `ok_converter_common::io::Vfs`; `main` is the command line.
//! The formats are described at the top of each module.

#[cfg(feature = "cli")]
pub mod arcade;
pub mod archive;
pub mod arena;
pub mod character;
pub mod cloth;
pub mod crowd;
pub mod flakes;
pub mod glb;
pub mod helpers;
pub mod lz;
pub mod math;
#[cfg(feature = "cli")]
pub mod media;
pub mod mif;
pub mod motion;
pub mod nud;
#[cfg(feature = "cli")]
pub mod server;
pub mod skeleton;
pub mod sway;
pub mod tim2;
