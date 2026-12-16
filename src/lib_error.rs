//! Error definitions for `cities_heightfield_from_gsi`.

use std::fmt::{self, Display, Formatter};

/// Crate-wide error type for heightfield generation, file export, geocoding, and GUI server operations.
#[derive(Debug)]
pub enum Error {
	/// GSI tile, catalog, or geocoding error.
	Gsi(gsi::GsiError),
	/// GSJ Seamless Elevation Tile or codec error.
	Gsj(gsj::GsjError),
	/// Geographic coordinate parsing or projection error.
	LonLat(lonlat::LonLatError),
	/// Image encoding or decoding error.
	ImageError(image::ImageError),
	/// File or socket I/O error.
	IOError(std::io::Error),
	/// Invalid user parameter or configuration.
	InvalidConfig(String),
	/// Place name query returned no matching coordinates.
	PlaceNotFound(String),
	/// Generation job was cancelled by the user.
	Cancelled,
}

impl Display for Error {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			Self::Gsi(err) => write!(f, "GSI error: {err}"),
			Self::Gsj(err) => write!(f, "GSJ error: {err}"),
			Self::LonLat(err) => write!(f, "coordinate error: {err}"),
			Self::ImageError(err) => write!(f, "image error: {err}"),
			Self::IOError(err) => write!(f, "I/O error: {err}"),
			Self::InvalidConfig(msg) => write!(f, "invalid configuration: {msg}"),
			Self::PlaceNotFound(query) => write!(f, "no location found for `{query}`"),
			Self::Cancelled => f.write_str("generation cancelled"),
		}
	}
}

impl std::error::Error for Error {
	fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
		match self {
			Self::Gsi(err) => Some(err),
			Self::Gsj(err) => Some(err),
			Self::LonLat(err) => Some(err),
			Self::ImageError(err) => Some(err),
			Self::IOError(err) => Some(err),
			Self::InvalidConfig(_) | Self::PlaceNotFound(_) | Self::Cancelled => None,
		}
	}
}

impl From<gsi::GsiError> for Error {
	fn from(value: gsi::GsiError) -> Self {
		Self::Gsi(value)
	}
}

impl From<gsj::GsjError> for Error {
	fn from(value: gsj::GsjError) -> Self {
		Self::Gsj(value)
	}
}

impl From<lonlat::LonLatError> for Error {
	fn from(value: lonlat::LonLatError) -> Self {
		Self::LonLat(value)
	}
}

impl From<image::ImageError> for Error {
	fn from(value: image::ImageError) -> Self {
		Self::ImageError(value)
	}
}

impl From<std::io::Error> for Error {
	fn from(value: std::io::Error) -> Self {
		Self::IOError(value)
	}
}
