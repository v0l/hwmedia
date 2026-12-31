extern "C" {
    fn mmap(
        addr: *mut std::ffi::c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut std::ffi::c_void;
    fn munmap(addr: *mut std::ffi::c_void, len: usize) -> i32;
    fn lseek(fd: i32, offset: i64, whence: i32) -> i64;
}

pub fn with_dmabuf<T>(fd: i32, read: impl FnOnce(&[u8]) -> T) -> Result<T, &'static str> {
    let len = unsafe { lseek(fd, 0, 2) };
    if len <= 0 {
        return Err("dma buf size unknown");
    }
    let ptr = unsafe { mmap(std::ptr::null_mut(), len as usize, 1, 1, fd, 0) };
    if ptr as isize == -1 {
        return Err("mmap of the dma buf failed");
    }
    let out = read(unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), len as usize) });
    unsafe { munmap(ptr, len as usize) };
    Ok(out)
}
