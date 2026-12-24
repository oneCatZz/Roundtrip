//! 响应体：小的放在内存里，大的写进临时文件再映射进来，两种读起来都是一段字节。

use std::{
    fs::{self, File},
    io::{self, BufWriter, Write},
    ops::Deref,
    path::Path,
    sync::Arc,
};

/// 超过这么大就改用临时文件。
const IN_MEMORY: usize = 8 * 1024 * 1024;
/// 解压以后最多收这么多，防止写满磁盘。
pub const MAX_BODY: usize = 1024 * 1024 * 1024;
pub const TOO_LARGE: &str = "响应超过 1 GB，已停止读取";

/// 复制它只增加引用，不复制内容。临时文件没有名字，最后一个引用消失就自动删掉；历史记录里的文件由历史记录自己管。
#[derive(Clone)]
pub enum Content {
    Memory(Arc<Vec<u8>>),
    File(Arc<(memmap2::Mmap, File)>),
}

impl Content {
    /// 读历史记录里存下来的响应体。
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        if file.metadata()?.len() <= IN_MEMORY as u64 {
            return Ok(fs::read(path)?.into());
        }
        // SAFETY: 这些文件写完才换成正式的名字，之后只会整个删掉，不会再改动或截短
        let map = unsafe { memmap2::Mmap::map(&file) }?;
        Ok(Self::File(Arc::new((map, file))))
    }
}

impl Default for Content {
    fn default() -> Self {
        vec![].into()
    }
}

impl From<Vec<u8>> for Content {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Memory(Arc::new(bytes))
    }
}

impl From<&[u8]> for Content {
    fn from(bytes: &[u8]) -> Self {
        bytes.to_vec().into()
    }
}

impl Deref for Content {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Memory(bytes) => bytes,
            Self::File(file) => &file.0,
        }
    }
}

/// 边写边攒成 `Content`。报错的内容可以直接给用户看。
#[derive(Default)]
pub struct Sink {
    memory: Vec<u8>,
    file: Option<BufWriter<File>>,
    len: usize,
}

fn unsaved(error: io::Error) -> io::Error {
    io::Error::other(format!("写临时文件失败：{error}"))
}

impl Sink {
    pub fn finish(mut self) -> io::Result<Content> {
        let Some(file) = self.file else {
            self.memory.shrink_to_fit();
            return Ok(self.memory.into());
        };
        let file = file.into_inner().map_err(|e| unsaved(e.into_error()))?;
        // SAFETY: 这个临时文件没有名字，只有这里能打开，写完以后不会再改动或截短
        let map = unsafe { memmap2::Mmap::map(&file) }.map_err(unsaved)?;
        Ok(Content::File(Arc::new((map, file))))
    }
}

impl Write for Sink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.len += data.len();
        if self.len > MAX_BODY {
            return Err(io::Error::other(TOO_LARGE));
        }
        if let Some(file) = &mut self.file {
            file.write_all(data).map_err(unsaved)?;
        } else if self.len > IN_MEMORY {
            let mut file = BufWriter::with_capacity(256 * 1024, tempfile::tempfile().map_err(unsaved)?);
            file.write_all(&std::mem::take(&mut self.memory)).and_then(|()| file.write_all(data)).map_err(unsaved)?;
            self.file = Some(file);
        } else {
            self.memory.extend_from_slice(data);
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
