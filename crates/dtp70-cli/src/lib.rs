//! The `dtp70` command: reading printed charts on an X-Rite DTP70.
//!
//! Everything testable lives in this library; the binary is a thin `main`.
//!
//! This part of the library is pure: file formats and colour science, no
//! instrument, no terminal.
//!
//! | Module | Contents |
//! |---|---|
//! | [`cgats`] | Reader and writer for the CGATS text of Argyll `.ti2` and `.ti3` files |
//! | [`chart`] | A `printtarg -i 70` chart from a `.ti2`: patches, geometry, sheets |
//! | [`colorimetry`] | 16-band spectra, XYZ, the XRDI/XRGA/GMDI calibration standards |
//! | [`output`] | The measurement result as `.ti3`, JSON or CSV; the partial file for resume |
//! | [`files`] | Reading and atomically writing the files |

pub mod cgats;
pub mod chart;
pub mod colorimetry;
pub mod files;
pub mod output;
