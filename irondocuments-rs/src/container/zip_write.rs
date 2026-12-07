// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bounded classic ZIP output for exchange-format packages.
use crate::PdfError;

pub fn write(members: &[(String, Vec<u8>)]) -> Result<Vec<u8>, PdfError> {
    let fail = || PdfError::ExportError("package exceeds classic ZIP limits".into());
    let count = u16::try_from(members.len()).map_err(|_| fail())?;
    let mut output = Vec::new();
    let mut central = Vec::new();
    for (name, body) in members {
        let name_len = u16::try_from(name.len()).map_err(|_| fail())?;
        let length = u32::try_from(body.len()).map_err(|_| fail())?;
        let offset = u32::try_from(output.len()).map_err(|_| fail())?;
        let checksum = super::zip::crc32(body);
        output.extend_from_slice(&0x04034b50_u32.to_le_bytes());
        for value in [20_u16, 0, 0, 0, 33] {
            output.extend_from_slice(&value.to_le_bytes());
        }
        for value in [checksum, length, length] {
            output.extend_from_slice(&value.to_le_bytes());
        }
        for value in [name_len, 0] {
            output.extend_from_slice(&value.to_le_bytes());
        }
        output.extend_from_slice(name.as_bytes());
        output.extend_from_slice(body);
        central.extend_from_slice(&0x02014b50_u32.to_le_bytes());
        for value in [20_u16, 20, 0, 0, 0, 33] {
            central.extend_from_slice(&value.to_le_bytes());
        }
        for value in [checksum, length, length] {
            central.extend_from_slice(&value.to_le_bytes());
        }
        for value in [name_len, 0, 0, 0, 0] {
            central.extend_from_slice(&value.to_le_bytes());
        }
        central.extend_from_slice(&0_u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let offset = u32::try_from(output.len()).map_err(|_| fail())?;
    let size = u32::try_from(central.len()).map_err(|_| fail())?;
    output.extend_from_slice(&central);
    u32::try_from(output.len()).map_err(|_| fail())?;
    output.extend_from_slice(&0x06054b50_u32.to_le_bytes());
    for value in [0_u16, 0, count, count] {
        output.extend_from_slice(&value.to_le_bytes());
    }
    output.extend_from_slice(&size.to_le_bytes());
    output.extend_from_slice(&offset.to_le_bytes());
    output.extend_from_slice(&0_u16.to_le_bytes());
    Ok(output)
}
