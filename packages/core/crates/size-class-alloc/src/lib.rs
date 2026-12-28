//! An allocator for single-threaded WebAssembly: small blocks come from pages with free lists by
//! size class, everything else from the allocator underneath (on wasm32, the standard library's
//! dlmalloc).
//!
//! The core's plans allocate and free millions of small blocks, about a quarter of the time of a
//! plan natively. Here allocating a small block is a pop from a list and freeing it a push: no
//! search, no coalescing, nothing that grows with the heap or the number of edits.
//!
//! - Sizes up to [`MAX_SMALL`] bytes with an alignment up to [`ALIGN`] are small. Classes are
//!   16 bytes apart up to 128, then four to each power of two (160, 192, 224, 256, 320, ...), so
//!   from 65 bytes up a block is at most 25% larger than asked for (below that, the 16-byte
//!   alignment is the step).
//! - Small blocks live in pages of [`PAGE`] bytes, aligned to [`PAGE`], each of one class, with a
//!   header at its start. A freed block goes onto the list of **its page** (found by masking its
//!   address), so what a page hands out next is close together however the heap was freed.
//! - A class allocates from its current page: the page's free list, then the never-used rest of
//!   the page by bumping. When that is used up, the next page is an emptied one from the pool
//!   (any class takes it), else the page of the class with the most free blocks (pages with free
//!   blocks sit in [`BINS`] lists by how much of them is free), else a new page. A page whose
//!   last block is freed goes to the pool; one emptied while current starts again from its first
//!   block, so a fresh or emptied page gives neighbours in order.
//! - Pages come in regions of [`REGION`] bytes from the underlying allocator and are never
//!   returned: the memory a session reaches for small blocks is kept for the next edit, which
//!   asks for blocks of the same sizes again.
//! - A block has no header: `dealloc` finds its page by address and `realloc` within one class
//!   returns the same block.
//!
//! # Safety of one thread
//!
//! The lists are plain cells with no lock. That holds because the core's WebAssembly module has
//! one thread: without the `atomics` target feature, a module's memory belongs to one agent, and
//! nothing else can call into it while an allocation runs (the allocator is not re-entered: it
//! calls only the underlying allocator, which does not allocate through this one). Building
//! for wasm32 with `atomics` is refused below. On other targets the `Sync` impl is absent, so
//! it cannot be a global allocator there; tests use one instance per thread.

use std::alloc::{GlobalAlloc, Layout};
use std::cell::UnsafeCell;
use std::ptr;

#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
compile_error!("size-class-alloc keeps its lists without locks: it needs a build without threads");

/// The largest small block, and so the largest class.
pub const MAX_SMALL: usize = 1024;
/// The alignment of every small block; layouts that ask for more go to the underlying allocator.
pub const ALIGN: usize = 16;
/// The size and alignment of a page.
pub const PAGE: usize = 64 * 1024;
/// What one request to the underlying allocator takes: a whole number of pages.
pub const REGION: usize = 1024 * 1024;
/// The bytes of a page taken by its header; its first block follows.
const HEADER: usize = 64;
/// Lists of a class's pages that have free blocks, by how much of the page is free: under a
/// quarter, under a half, under three quarters, more.
const BINS: usize = 4;
/// A page in no list: full, or the current page of its class.
const OUT: u8 = u8::MAX;
/// A page in the pool of emptied pages.
const POOLED: u8 = u8::MAX - 1;

const _: () = assert!(PAGE.is_power_of_two() && REGION.is_multiple_of(PAGE));
const _: () = assert!(HEADER + MAX_SMALL <= PAGE);
const _: () = assert!(std::mem::size_of::<Page>() <= HEADER);

/// How many classes there are.
const CLASSES: usize = class_of(MAX_SMALL) + 1;

/// The size of each class.
const SIZES: [usize; CLASSES] = {
    let mut sizes = [0; CLASSES];
    let mut class = 0;
    while class < CLASSES {
        sizes[class] = if class < 8 {
            (class + 1) * 16
        } else {
            let step = class - 8;
            (4 + step % 4 + 1) << (7 + step / 4 - 2)
        };
        class += 1;
    }
    sizes
};

/// The class of a size from 1 to [`MAX_SMALL`].
#[inline]
const fn class_of(size: usize) -> usize {
    if size <= 128 {
        (size - 1) / 16
    } else {
        let below = size - 1;
        let log = (usize::BITS - 1 - below.leading_zeros()) as usize;
        8 + (log - 7) * 4 + ((below >> (log - 2)) & 3)
    }
}

#[inline]
const fn is_small(layout: &Layout) -> bool {
    layout.size() <= MAX_SMALL && layout.align() <= ALIGN
}

/// How many blocks of each class fit a page.
const CAPACITY: [usize; CLASSES] = {
    let mut capacity = [0; CLASSES];
    let mut class = 0;
    while class < CLASSES {
        capacity[class] = (PAGE - HEADER) / SIZES[class];
        class += 1;
    }
    capacity
};

/// A block on a free list: its first word is the next block's address.
struct Free {
    next: *mut Free,
}

/// The header at the start of a page.
struct Page {
    /// Freed blocks of the page.
    free: *mut Free,
    /// The start of the page's never-used blocks.
    bump: *mut u8,
    /// The neighbours in the list the page is in (a bin of its class, or the pool).
    next: *mut Page,
    prev: *mut Page,
    /// Blocks handed out and not freed.
    used: u32,
    class: u8,
    /// The bin the page is in, [`OUT`] or [`POOLED`].
    bin: u8,
}

impl Page {
    #[inline]
    fn start(page: *mut Page) -> *mut u8 {
        // SAFETY: a page has `HEADER` bytes before its first block.
        unsafe { page.cast::<u8>().add(HEADER) }
    }

    #[inline]
    fn end(page: *mut Page) -> *mut u8 {
        // SAFETY: the page is `PAGE` bytes.
        unsafe { page.cast::<u8>().add(PAGE) }
    }
}

struct State {
    /// The page each class allocates from, or null.
    current: [*mut Page; CLASSES],
    /// The pages of each class with free blocks, other than the current one.
    bins: [[*mut Page; BINS]; CLASSES],
    /// Emptied pages, of any class.
    pool: *mut Page,
    /// The unused rest of the current region.
    next: *mut u8,
    left: usize,
}

/// The allocator: pages with free lists by size class over `B`.
pub struct SizeClasses<B: GlobalAlloc> {
    backing: B,
    state: UnsafeCell<State>,
}

// SAFETY: see "Safety of one thread" above. Only wasm32 without atomics, where a module has one
// thread, qualifies.
#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
unsafe impl<B: GlobalAlloc + Sync> Sync for SizeClasses<B> {}

impl State {
    /// Takes `page` out of the list it is in.
    #[inline]
    unsafe fn unlink(&mut self, page: *mut Page) {
        // SAFETY: the page is in a list, so its neighbours are null or pages.
        unsafe {
            let Page {
                next,
                prev,
                class,
                bin,
                ..
            } = *page;
            if !next.is_null() {
                (*next).prev = prev;
            }
            if !prev.is_null() {
                (*prev).next = next;
            } else if bin == POOLED {
                self.pool = next;
            } else {
                self.bins[class as usize][bin as usize] = next;
            }
            (*page).bin = OUT;
        }
    }

    /// Puts `page` at the front of `head`'s list.
    #[inline]
    unsafe fn push(head: &mut *mut Page, page: *mut Page, bin: u8) {
        // SAFETY: the page is in no list.
        unsafe {
            (*page).prev = ptr::null_mut();
            (*page).next = *head;
            if !(*head).is_null() {
                (**head).prev = page;
            }
            *head = page;
            (*page).bin = bin;
        }
    }
}

impl<B: GlobalAlloc> SizeClasses<B> {
    pub const fn new(backing: B) -> Self {
        Self {
            backing,
            state: UnsafeCell::new(State {
                current: [ptr::null_mut(); CLASSES],
                bins: [[ptr::null_mut(); BINS]; CLASSES],
                pool: ptr::null_mut(),
                next: ptr::null_mut(),
                left: 0,
            }),
        }
    }

    /// A block of `class` from a new current page, or null when memory is out.
    #[cold]
    unsafe fn refill(&self, state: &mut State, class: usize) -> *mut u8 {
        // SAFETY: one thread; the pages are ours and in the lists their `bin` says.
        let page = unsafe {
            if !state.pool.is_null() {
                let page = state.pool;
                state.unlink(page);
                page
            } else if let Some(bin) = (0..BINS).rev().find(|&b| !state.bins[class][b].is_null()) {
                let page = state.bins[class][bin];
                state.unlink(page);
                page
            } else {
                let page = self.new_page(state);
                if page.is_null() {
                    return ptr::null_mut();
                }
                page
            }
        };
        // SAFETY: the page is ours and in no list.
        unsafe {
            if (*page).class as usize != class || (*page).used == 0 {
                (*page).free = ptr::null_mut();
                (*page).bump = Page::start(page);
                (*page).used = 0;
                (*page).class = class as u8;
            }
            state.current[class] = page;
            self.take(page, class)
        }
    }

    /// A block of the class from `page`, which has one.
    #[inline]
    unsafe fn take(&self, page: *mut Page, class: usize) -> *mut u8 {
        // SAFETY: the caller's contract: the page has a freed block or room to bump.
        unsafe {
            let head = (*page).free;
            if !head.is_null() {
                (*page).free = (*head).next;
                (*page).used += 1;
                return head.cast();
            }
            let size = SIZES[class];
            let block = (*page).bump;
            if (Page::end(page) as usize) - (block as usize) >= size {
                (*page).bump = block.add(size);
                (*page).used += 1;
                return block;
            }
            ptr::null_mut()
        }
    }

    /// A page never used, from the current region or a new one.
    #[cold]
    unsafe fn new_page(&self, state: &mut State) -> *mut Page {
        if state.left < PAGE {
            // SAFETY: the layout is not empty; alignment is a power of two.
            let region = unsafe {
                self.backing
                    .alloc(Layout::from_size_align_unchecked(REGION, PAGE))
            };
            if region.is_null() {
                return ptr::null_mut();
            }
            state.next = region;
            state.left = REGION;
        }
        let page: *mut Page = state.next.cast();
        // SAFETY: `PAGE` bytes are left in the region.
        state.next = unsafe { state.next.add(PAGE) };
        state.left -= PAGE;
        // SAFETY: the page is ours, and a whole page is written below or by `refill`.
        unsafe {
            page.write(Page {
                free: ptr::null_mut(),
                bump: Page::start(page),
                next: ptr::null_mut(),
                prev: ptr::null_mut(),
                used: 0,
                class: u8::MAX,
                bin: OUT,
            });
        }
        page
    }

    /// `block` copied into a new one of `new`'s layout, and freed.
    #[inline]
    unsafe fn moved(&self, block: *mut u8, layout: Layout, new: Layout) -> *mut u8 {
        // SAFETY: the caller's contract; the two blocks are distinct and live.
        unsafe {
            let moved = self.alloc(new);
            if !moved.is_null() {
                ptr::copy_nonoverlapping(block, moved, layout.size().min(new.size()));
                self.dealloc(block, layout);
            }
            moved
        }
    }
}

unsafe impl<B: GlobalAlloc> GlobalAlloc for SizeClasses<B> {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !is_small(&layout) {
            // SAFETY: the caller's contract.
            return unsafe { self.backing.alloc(layout) };
        }
        let class = class_of(layout.size());
        // SAFETY: one thread, and no reference to the state outlives this call.
        unsafe {
            let state = &mut *self.state.get();
            let page = state.current[class];
            if !page.is_null() {
                let block = self.take(page, class);
                if !block.is_null() {
                    return block;
                }
            }
            self.refill(state, class)
        }
    }

    #[inline]
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if !is_small(&layout) {
            // SAFETY: the caller's contract: `block` came from the backing allocator.
            return unsafe { self.backing.dealloc(block, layout) };
        }
        // SAFETY: one thread; `block` is a small block, so it is in a page of ours, at least
        // 16 bytes.
        unsafe {
            let page = (block as usize & !(PAGE - 1)) as *mut Page;
            let freed: *mut Free = block.cast();
            (*freed).next = (*page).free;
            (*page).free = freed;
            (*page).used -= 1;
            let state = &mut *self.state.get();
            let class = (*page).class as usize;
            if state.current[class] == page {
                if (*page).used == 0 {
                    (*page).free = ptr::null_mut();
                    (*page).bump = Page::start(page);
                }
                return;
            }
            self.shelve(state, page, class);
        }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !is_small(&layout) {
            // SAFETY: the caller's contract.
            return unsafe { self.backing.alloc_zeroed(layout) };
        }
        // SAFETY: as in `alloc`; the block has at least `layout.size()` bytes.
        unsafe {
            let block = self.alloc(layout);
            if !block.is_null() {
                ptr::write_bytes(block, 0, layout.size());
            }
            block
        }
    }

    #[inline]
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's contract: `new_size` is not zero and fits `layout.align()`.
        let new = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        match (is_small(&layout), is_small(&new)) {
            (false, false) => {
                // SAFETY: the caller's contract.
                unsafe { self.backing.realloc(block, layout, new_size) }
            }
            (true, true) if class_of(layout.size()) == class_of(new_size) => block,
            _ => unsafe { self.moved(block, layout, new) },
        }
    }
}

impl<B: GlobalAlloc> SizeClasses<B> {
    /// Files a page that is not current after a block of it was freed: into the pool when it is
    /// empty, else into the bin its free share says.
    #[inline]
    unsafe fn shelve(&self, state: &mut State, page: *mut Page, class: usize) {
        // SAFETY: the page is ours; `bin` says which list it is in.
        unsafe {
            let used = (*page).used as usize;
            if used == 0 {
                if (*page).bin != POOLED {
                    if (*page).bin != OUT {
                        state.unlink(page);
                    }
                    (*page).free = ptr::null_mut();
                    (*page).bump = Page::start(page);
                    State::push(&mut state.pool, page, POOLED);
                }
                return;
            }
            let capacity = CAPACITY[class];
            let free = capacity - used;
            let bin = (free * 4 >= capacity) as u8
                + (free * 2 >= capacity) as u8
                + (free * 4 >= capacity * 3) as u8;
            if (*page).bin != bin {
                if (*page).bin != OUT {
                    state.unlink(page);
                }
                State::push(&mut state.bins[class][bin as usize], page, bin);
            }
        }
    }
}

#[cfg(test)]
mod tests;
