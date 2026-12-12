//! 极简 SQLite 封装（直接调系统 libsqlite3，不引入第三方 crate / 不增加包体）。
//!
//! 只覆盖历史记录需要的部分：打开、建表、一行插入、按条件读取、删除。
//! SQL 字符串都来自代码常量；用户数据一律走 bind，不拼 SQL。
//! macOS / Linux 链接系统的 sqlite3；Windows 没有可链接的导入库，运行时加载系统自带的
//! winsqlite3.dll（见文末 `win` 模块）。

use std::ffi::{c_int, c_void, CStr, CString};
use std::path::Path;

#[cfg(not(target_os = "windows"))]
use std::ffi::c_char;

#[cfg(not(target_os = "windows"))]
#[link(name = "sqlite3")]
extern "C" {
    fn sqlite3_open_v2(
        filename: *const c_char,
        db: *mut *mut c_void,
        flags: c_int,
        vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close(db: *mut c_void) -> c_int;
    fn sqlite3_errmsg(db: *mut c_void) -> *const c_char;
    fn sqlite3_exec(
        db: *mut c_void,
        sql: *const c_char,
        callback: *const c_void,
        arg: *mut c_void,
        errmsg: *mut *mut c_char,
    ) -> c_int;
    fn sqlite3_prepare_v2(
        db: *mut c_void,
        sql: *const c_char,
        nbyte: c_int,
        stmt: *mut *mut c_void,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_step(stmt: *mut c_void) -> c_int;
    fn sqlite3_finalize(stmt: *mut c_void) -> c_int;
    fn sqlite3_bind_int64(stmt: *mut c_void, index: c_int, value: i64) -> c_int;
    fn sqlite3_bind_blob(
        stmt: *mut c_void,
        index: c_int,
        ptr: *const c_void,
        len: c_int,
        destructor: *const c_void,
    ) -> c_int;
    fn sqlite3_column_int64(stmt: *mut c_void, col: c_int) -> i64;
    fn sqlite3_column_blob(stmt: *mut c_void, col: c_int) -> *const c_void;
    fn sqlite3_column_bytes(stmt: *mut c_void, col: c_int) -> c_int;
    fn sqlite3_column_count(stmt: *mut c_void) -> c_int;
}

#[cfg(target_os = "windows")]
use win::{
    sqlite3_bind_blob, sqlite3_bind_int64, sqlite3_close, sqlite3_column_blob, sqlite3_column_bytes,
    sqlite3_column_count, sqlite3_column_int64, sqlite3_errmsg, sqlite3_exec, sqlite3_finalize,
    sqlite3_open_v2, sqlite3_prepare_v2, sqlite3_step,
};

/// 系统的 SQLite 能不能用（Windows 上取决于 winsqlite3.dll 的入口是否齐全）
#[cfg(not(target_os = "windows"))]
fn available() -> bool {
    true
}

#[cfg(target_os = "windows")]
use win::available;

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;
const OPEN_READWRITE: c_int = 0x0000_0002;
const OPEN_CREATE: c_int = 0x0000_0004;

pub enum Step {
    Row,
    Done,
}

pub struct Db {
    raw: *mut c_void,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self, String> {
        if !available() {
            return Err("系统自带的 SQLite（winsqlite3.dll）不可用".to_string());
        }
        let c = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|_| "数据库路径包含 NUL".to_string())?;
        let mut raw: *mut c_void = std::ptr::null_mut();
        let rc = unsafe {
            sqlite3_open_v2(
                c.as_ptr(),
                &mut raw,
                OPEN_READWRITE | OPEN_CREATE,
                std::ptr::null(),
            )
        };
        if rc != SQLITE_OK {
            let msg = if raw.is_null() {
                format!("sqlite3_open_v2 失败：{rc}")
            } else {
                unsafe { errmsg(raw) }
            };
            if !raw.is_null() {
                unsafe { sqlite3_close(raw) };
            }
            return Err(msg);
        }
        let db = Db { raw };
        db.exec("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
        Ok(db)
    }

    pub fn exec(&self, sql: &str) -> Result<(), String> {
        let c = CString::new(sql).map_err(|_| "SQL 含 NUL".to_string())?;
        let rc = unsafe {
            sqlite3_exec(
                self.raw,
                c.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc == SQLITE_OK {
            Ok(())
        } else {
            Err(unsafe { errmsg(self.raw) })
        }
    }

    pub fn prepare(&self, sql: &str) -> Result<Stmt<'_>, String> {
        let c = CString::new(sql).map_err(|_| "SQL 含 NUL".to_string())?;
        let mut raw: *mut c_void = std::ptr::null_mut();
        let rc = unsafe {
            sqlite3_prepare_v2(self.raw, c.as_ptr(), -1, &mut raw, std::ptr::null_mut())
        };
        if rc != SQLITE_OK {
            return Err(unsafe { errmsg(self.raw) });
        }
        Ok(Stmt {
            raw,
            _db: std::marker::PhantomData,
        })
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        unsafe {
            sqlite3_close(self.raw);
        }
    }
}

pub struct Stmt<'a> {
    raw: *mut c_void,
    _db: std::marker::PhantomData<&'a Db>,
}

impl Stmt<'_> {
    pub fn bind_i64(&mut self, index: i32, value: i64) -> Result<(), String> {
        if unsafe { sqlite3_bind_int64(self.raw, index, value) } == SQLITE_OK {
            Ok(())
        } else {
            Err("sqlite3_bind_int64 失败".to_string())
        }
    }

    pub fn bind_blob(&mut self, index: i32, value: &[u8]) -> Result<(), String> {
        // SQLITE_TRANSIENT(-1)：让 sqlite 立即复制一份
        let transient = -1isize as *const c_void;
        let rc = unsafe {
            sqlite3_bind_blob(
                self.raw,
                index,
                if value.is_empty() {
                    std::ptr::null()
                } else {
                    value.as_ptr() as *const _
                },
                value.len() as c_int,
                transient,
            )
        };
        if rc == SQLITE_OK {
            Ok(())
        } else {
            Err("sqlite3_bind_blob 失败".to_string())
        }
    }

    pub fn step(&mut self) -> Result<Step, String> {
        match unsafe { sqlite3_step(self.raw) } {
            SQLITE_ROW => Ok(Step::Row),
            SQLITE_DONE => Ok(Step::Done),
            rc => Err(format!("sqlite3_step 失败：{rc}")),
        }
    }

    pub fn column_i64(&self, col: i32) -> i64 {
        unsafe { sqlite3_column_int64(self.raw, col) }
    }

    pub fn column_blob(&self, col: i32) -> Vec<u8> {
        unsafe {
            let n = sqlite3_column_bytes(self.raw, col);
            if n <= 0 {
                return Vec::new();
            }
            let p = sqlite3_column_blob(self.raw, col);
            if p.is_null() {
                return Vec::new();
            }
            std::slice::from_raw_parts(p as *const u8, n as usize).to_vec()
        }
    }

    pub fn column_count(&self) -> i32 {
        unsafe { sqlite3_column_count(self.raw) }
    }
}

impl Drop for Stmt<'_> {
    fn drop(&mut self) {
        unsafe {
            sqlite3_finalize(self.raw);
        }
    }
}

unsafe fn errmsg(db: *mut c_void) -> String {
    if db.is_null() {
        return "sqlite 空句柄".to_string();
    }
    let p = sqlite3_errmsg(db);
    if p.is_null() {
        "sqlite 错误".to_string()
    } else {
        CStr::from_ptr(p).to_string_lossy().to_string()
    }
}

/// Windows：系统自带的 winsqlite3.dll 没有导入库，运行时加载。只在系统目录里找
/// （不从应用目录加载同名 DLL）；缺任何一个入口都算不可用，由 `available()` 报告，
/// 调用方据此停用历史/图标功能而不是崩溃。
#[cfg(target_os = "windows")]
mod win {
    use std::ffi::{c_char, c_int, c_void, CStr};
    use std::sync::OnceLock;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    }

    /// LOAD_LIBRARY_SEARCH_SYSTEM32
    const SEARCH_SYSTEM32: u32 = 0x0000_0800;
    /// 入口不可用时各函数的失败值：返回码用 SQLITE_ERROR，指针用空
    const SQLITE_ERROR: c_int = 1;

    type Db = *mut c_void;
    type Stmt = *mut c_void;

    /// 这里用到的全部入口；类型与 <sqlite3.h> 一致
    struct Api {
        open_v2: unsafe extern "C" fn(*const c_char, *mut Db, c_int, *const c_char) -> c_int,
        close: unsafe extern "C" fn(Db) -> c_int,
        errmsg: unsafe extern "C" fn(Db) -> *const c_char,
        exec: unsafe extern "C" fn(
            Db,
            *const c_char,
            *const c_void,
            *mut c_void,
            *mut *mut c_char,
        ) -> c_int,
        prepare_v2: unsafe extern "C" fn(
            Db,
            *const c_char,
            c_int,
            *mut Stmt,
            *mut *const c_char,
        ) -> c_int,
        step: unsafe extern "C" fn(Stmt) -> c_int,
        finalize: unsafe extern "C" fn(Stmt) -> c_int,
        bind_int64: unsafe extern "C" fn(Stmt, c_int, i64) -> c_int,
        bind_blob: unsafe extern "C" fn(
            Stmt,
            c_int,
            *const c_void,
            c_int,
            *const c_void,
        ) -> c_int,
        column_int64: unsafe extern "C" fn(Stmt, c_int) -> i64,
        column_blob: unsafe extern "C" fn(Stmt, c_int) -> *const c_void,
        column_bytes: unsafe extern "C" fn(Stmt, c_int) -> c_int,
        column_count: unsafe extern "C" fn(Stmt) -> c_int,
    }

    fn api() -> Option<&'static Api> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(|| {
            let name: Vec<u16> = "winsqlite3.dll\0".encode_utf16().collect();
            let module = unsafe {
                LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), SEARCH_SYSTEM32)
            };
            if module.is_null() {
                return None;
            }
            Some(Api {
                open_v2: symbol(module, c"sqlite3_open_v2")?,
                close: symbol(module, c"sqlite3_close")?,
                errmsg: symbol(module, c"sqlite3_errmsg")?,
                exec: symbol(module, c"sqlite3_exec")?,
                prepare_v2: symbol(module, c"sqlite3_prepare_v2")?,
                step: symbol(module, c"sqlite3_step")?,
                finalize: symbol(module, c"sqlite3_finalize")?,
                bind_int64: symbol(module, c"sqlite3_bind_int64")?,
                bind_blob: symbol(module, c"sqlite3_bind_blob")?,
                column_int64: symbol(module, c"sqlite3_column_int64")?,
                column_blob: symbol(module, c"sqlite3_column_blob")?,
                column_bytes: symbol(module, c"sqlite3_column_bytes")?,
                column_count: symbol(module, c"sqlite3_column_count")?,
            })
        })
        .as_ref()
    }

    /// 取一个入口；函数指针与句柄同宽，直接转
    fn symbol<T>(module: *mut c_void, name: &CStr) -> Option<T> {
        let ptr = unsafe { GetProcAddress(module, name.as_ptr() as *const c_char) };
        if ptr.is_null() {
            None
        } else {
            Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&ptr) })
        }
    }

    pub(super) fn available() -> bool {
        api().is_some()
    }

    /// 下面每个包装都和系统库里同名同签名，`Db` / `Stmt` 的调用处因此不用分平台
    macro_rules! wrap {
        ($(#[$m:meta])* fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty = $entry:ident, $fail:expr) => {
            $(#[$m])*
            pub(super) unsafe fn $name($($arg: $ty),*) -> $ret {
                let Some(api) = api() else { return $fail };
                (api.$entry)($($arg),*)
            }
        };
    }

    wrap!(fn sqlite3_open_v2(filename: *const c_char, db: *mut Db, flags: c_int, vfs: *const c_char) -> c_int = open_v2, SQLITE_ERROR);
    wrap!(fn sqlite3_close(db: Db) -> c_int = close, SQLITE_ERROR);
    wrap!(fn sqlite3_errmsg(db: Db) -> *const c_char = errmsg, std::ptr::null());
    wrap!(fn sqlite3_exec(db: Db, sql: *const c_char, callback: *const c_void, arg: *mut c_void, errmsg: *mut *mut c_char) -> c_int = exec, SQLITE_ERROR);
    wrap!(fn sqlite3_prepare_v2(db: Db, sql: *const c_char, nbyte: c_int, stmt: *mut Stmt, tail: *mut *const c_char) -> c_int = prepare_v2, SQLITE_ERROR);
    wrap!(fn sqlite3_step(stmt: Stmt) -> c_int = step, SQLITE_ERROR);
    wrap!(fn sqlite3_finalize(stmt: Stmt) -> c_int = finalize, SQLITE_ERROR);
    wrap!(fn sqlite3_bind_int64(stmt: Stmt, index: c_int, value: i64) -> c_int = bind_int64, SQLITE_ERROR);
    wrap!(fn sqlite3_bind_blob(stmt: Stmt, index: c_int, value: *const c_void, len: c_int, destructor: *const c_void) -> c_int = bind_blob, SQLITE_ERROR);
    wrap!(fn sqlite3_column_int64(stmt: Stmt, col: c_int) -> i64 = column_int64, 0);
    wrap!(fn sqlite3_column_blob(stmt: Stmt, col: c_int) -> *const c_void = column_blob, std::ptr::null());
    wrap!(fn sqlite3_column_bytes(stmt: Stmt, col: c_int) -> c_int = column_bytes, 0);
    wrap!(fn sqlite3_column_count(stmt: Stmt) -> c_int = column_count, 0);
}
