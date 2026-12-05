//! 极简 SQLite 封装（直接调系统 libsqlite3，不引入第三方 crate / 不增加包体）。
//!
//! 只覆盖历史记录需要的部分：打开、建表、一行插入、按条件读取、删除。
//! SQL 字符串都来自代码常量；用户数据一律走 bind，不拼 SQL。

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;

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
