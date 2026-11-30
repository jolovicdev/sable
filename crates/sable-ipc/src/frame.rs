use std::io::{self, Read};

use serde::Serialize;
use serde::de::DeserializeOwned;

pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("frame of {0} bytes exceeds the {MAX_FRAME_LEN} byte limit")]
    TooLarge(usize),
    #[error("could not encode message: {0}")]
    Encode(#[from] rmp_serde::encode::Error),
    #[error("could not decode message: {0}")]
    Decode(#[from] rmp_serde::decode::Error),
}

pub fn encode<T: Serialize>(msg: &T) -> Result<Vec<u8>, FrameError> {
    let mut buf = vec![0u8; 4];
    rmp_serde::encode::write_named(&mut buf, msg)?;
    let len = buf.len() - 4;
    if len > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge(len));
    }
    let prefix = u32::try_from(len).map_err(|_| FrameError::TooLarge(len))?;
    buf[..4].copy_from_slice(&prefix.to_be_bytes());
    Ok(buf)
}

pub fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, FrameError> {
    Ok(rmp_serde::from_slice(body)?)
}

fn check_len(prefix: [u8; 4]) -> Result<usize, FrameError> {
    let len = u32::from_be_bytes(prefix) as usize;
    (len <= MAX_FRAME_LEN)
        .then_some(len)
        .ok_or(FrameError::TooLarge(len))
}

pub fn read_frame(reader: &mut impl Read) -> Result<Option<Vec<u8>>, FrameError> {
    let mut prefix = [0u8; 4];
    match reader.read_exact(&mut prefix) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let mut body = vec![0u8; check_len(prefix)?];
    reader.read_exact(&mut body)?;
    Ok(Some(body))
}

pub fn read_message<T: DeserializeOwned>(reader: &mut impl Read) -> Result<Option<T>, FrameError> {
    read_frame(reader)?.map(|body| decode(&body)).transpose()
}

#[cfg(feature = "client")]
pub mod async_io {
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

    use super::*;

    pub async fn read_frame<R: AsyncRead + Unpin>(
        reader: &mut R,
    ) -> Result<Option<Vec<u8>>, FrameError> {
        let mut prefix = [0u8; 4];
        match reader.read_exact(&mut prefix).await {
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(err) => return Err(err.into()),
        }
        let mut body = vec![0u8; check_len(prefix)?];
        reader.read_exact(&mut body).await?;
        Ok(Some(body))
    }

    pub async fn read_message<T: DeserializeOwned, R: AsyncRead + Unpin>(
        reader: &mut R,
    ) -> Result<Option<T>, FrameError> {
        read_frame(reader)
            .await?
            .map(|body| decode(&body))
            .transpose()
    }

    pub async fn write_message<T: Serialize, W: AsyncWrite + Unpin>(
        writer: &mut W,
        msg: &T,
    ) -> Result<(), FrameError> {
        writer.write_all(&encode(msg)?).await?;
        writer.flush().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_detect_eof() {
        let mut buf = encode(&vec!["a".to_string(), "b".to_string()]).unwrap();
        buf.extend(encode(&42u32).unwrap());
        let mut cursor = io::Cursor::new(buf);
        let first: Vec<String> = read_message(&mut cursor).unwrap().unwrap();
        let second: u32 = read_message(&mut cursor).unwrap().unwrap();
        assert_eq!(
            (first.as_slice(), second),
            (&["a".into(), "b".into()][..], 42)
        );
        assert!(read_message::<u32>(&mut cursor).unwrap().is_none());
    }

    #[test]
    fn oversized_length_prefix_is_rejected() {
        let mut cursor = io::Cursor::new(u32::MAX.to_be_bytes().to_vec());
        assert!(matches!(
            read_frame(&mut cursor),
            Err(FrameError::TooLarge(_))
        ));
    }

    #[test]
    fn truncated_body_is_an_error() {
        let mut bytes = 10u32.to_be_bytes().to_vec();
        bytes.extend_from_slice(b"abc");
        let mut cursor = io::Cursor::new(bytes);
        assert!(matches!(read_frame(&mut cursor), Err(FrameError::Io(_))));
    }
}
