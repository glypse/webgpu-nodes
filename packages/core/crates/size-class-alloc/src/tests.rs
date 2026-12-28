use super::*;
use std::alloc::System;

/// A small xorshift generator: the tests need the same sequence every run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

struct Live {
    ptr: *mut u8,
    layout: Layout,
    tag: u8,
}

fn fill(live: &Live, from: usize) {
    for i in from..live.layout.size() {
        unsafe { live.ptr.add(i).write(live.tag.wrapping_add(i as u8)) };
    }
}

fn check(live: &Live, len: usize) {
    for i in 0..len {
        assert_eq!(
            unsafe { live.ptr.add(i).read() },
            live.tag.wrapping_add(i as u8),
            "contents of a {}-byte block changed",
            live.layout.size()
        );
    }
}

#[test]
fn classes_are_ordered_and_close() {
    let mut class = 0;
    for size in 1..=MAX_SMALL {
        class = class.max(class_of(size));
        assert_eq!(class_of(size), class, "classes never go down as sizes grow");
        let held = SIZES[class_of(size)];
        assert!(held >= size, "{size} does not fit class of {held}");
        assert!(held.is_multiple_of(16));
        if size > 64 {
            assert!(
                held * 100 <= size * 125 + 100,
                "{size} wastes too much in {held}"
            );
        }
        if class > 0 {
            assert!(
                SIZES[class - 1] < size,
                "{size} could have used a smaller class"
            );
        }
    }
    assert_eq!(SIZES[CLASSES - 1], MAX_SMALL);
    assert_eq!(class_of(MAX_SMALL), CLASSES - 1);
}

#[test]
fn random_allocation_against_a_model() {
    let allocator = SizeClasses::new(System);
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut live: Vec<Live> = Vec::new();
    let mut reused = 0;
    let mut seen = std::collections::HashSet::new();
    for step in 0..60_000 {
        let action = random.below(10);
        if live.len() < 50 || action < 4 {
            let size = match random.below(8) {
                0 => 1 + random.below(4000),
                1 => 1 + random.below(MAX_SMALL),
                _ => 1 + random.below(200),
            };
            let align = [1, 2, 4, 8, 16, 16, 16, 32][random.below(8)];
            let layout = Layout::from_size_align(size, align).unwrap();
            let ptr = unsafe { allocator.alloc(layout) };
            assert!(!ptr.is_null());
            assert_eq!(ptr as usize % align, 0, "alignment {align} of {size} bytes");
            if is_small(&layout) && !seen.insert(ptr as usize) {
                reused += 1;
            }
            let block = Live {
                ptr,
                layout,
                tag: random.next() as u8,
            };
            fill(&block, 0);
            live.push(block);
        } else if action < 7 {
            let block = live.swap_remove(random.below(live.len()));
            check(&block, block.layout.size());
            unsafe { allocator.dealloc(block.ptr, block.layout) };
        } else if action < 9 {
            let index = random.below(live.len());
            let block = &mut live[index];
            check(block, block.layout.size());
            let bound = if random.below(4) == 0 { 3000 } else { 300 };
            let new_size = 1 + random.below(bound);
            let kept = block.layout.size().min(new_size);
            let ptr = unsafe { allocator.realloc(block.ptr, block.layout, new_size) };
            assert!(!ptr.is_null());
            assert_eq!(ptr as usize % block.layout.align(), 0);
            if is_small(&block.layout)
                && is_small(&Layout::from_size_align(new_size, block.layout.align()).unwrap())
                && class_of(block.layout.size()) == class_of(new_size)
            {
                assert_eq!(ptr, block.ptr, "the same class keeps its block");
            }
            block.ptr = ptr;
            block.layout = Layout::from_size_align(new_size, block.layout.align()).unwrap();
            check(block, kept);
            fill(block, 0);
        } else {
            let size = 1 + random.below(600);
            let layout = Layout::from_size_align(size, 8).unwrap();
            let ptr = unsafe { allocator.alloc_zeroed(layout) };
            assert!((0..size).all(|i| unsafe { ptr.add(i).read() } == 0));
            let block = Live {
                ptr,
                layout,
                tag: random.next() as u8,
            };
            fill(&block, 0);
            live.push(block);
        }
        if step % 1000 == 0 {
            overlaps(&live);
        }
    }
    overlaps(&live);
    for block in live {
        check(&block, block.layout.size());
        unsafe { allocator.dealloc(block.ptr, block.layout) };
    }
    assert!(reused > 10_000, "freed blocks are used again ({reused})");
}

/// Heaps that grow, empty and grow again with other sizes, so pages move between classes, the
/// pool and the bins.
#[test]
fn pages_changing_class_against_a_model() {
    let allocator = SizeClasses::new(System);
    let mut random = Random(0x1234_5678_9ABC_DEF1);
    let mut live: Vec<Live> = Vec::new();
    for round in 0..12 {
        let low = 1 + round * 70 % 900;
        let high = low + 1 + random.below(120);
        for _ in 0..4_000 {
            let size = low + random.below(high - low).min(MAX_SMALL - low);
            let layout = Layout::from_size_align(size, 8).unwrap();
            let ptr = unsafe { allocator.alloc(layout) };
            assert!(!ptr.is_null());
            let block = Live {
                ptr,
                layout,
                tag: random.next() as u8,
            };
            fill(&block, 0);
            live.push(block);
            // Now and then a block of an earlier round goes, in any order.
            if random.below(3) == 0 {
                let block = live.swap_remove(random.below(live.len()));
                check(&block, block.layout.size());
                unsafe { allocator.dealloc(block.ptr, block.layout) };
            }
        }
        overlaps(&live);
        // Free most of it, in a shuffled order.
        while live.len() > 100 {
            let block = live.swap_remove(random.below(live.len()));
            check(&block, block.layout.size());
            unsafe { allocator.dealloc(block.ptr, block.layout) };
        }
    }
    for block in live {
        check(&block, block.layout.size());
        unsafe { allocator.dealloc(block.ptr, block.layout) };
    }
}

/// No two live blocks share a byte.
fn overlaps(live: &[Live]) {
    let mut spans: Vec<(usize, usize)> = live
        .iter()
        .map(|b| (b.ptr as usize, b.ptr as usize + b.layout.size()))
        .collect();
    spans.sort_unstable();
    for pair in spans.windows(2) {
        assert!(pair[0].1 <= pair[1].0, "two live blocks overlap");
    }
}

#[test]
fn a_freed_block_comes_back_first() {
    let allocator = SizeClasses::new(System);
    let layout = Layout::from_size_align(40, 8).unwrap();
    unsafe {
        let keep = allocator.alloc(layout);
        let a = allocator.alloc(layout);
        let b = allocator.alloc(layout);
        allocator.dealloc(a, layout);
        allocator.dealloc(b, layout);
        assert_eq!(allocator.alloc(layout), b);
        assert_eq!(allocator.alloc(layout), a);
        // Any size of the class takes the same list.
        allocator.dealloc(a, layout);
        assert_eq!(allocator.alloc(Layout::from_size_align(48, 4).unwrap()), a);
        allocator.dealloc(keep, layout);
    }
}

#[test]
fn a_fresh_page_hands_out_neighbours_in_order() {
    let allocator = SizeClasses::new(System);
    let layout = Layout::from_size_align(48, 8).unwrap();
    unsafe {
        let blocks: Vec<*mut u8> = (0..100).map(|_| allocator.alloc(layout)).collect();
        for pair in blocks.windows(2) {
            assert_eq!(pair[1] as usize - pair[0] as usize, 48);
        }
        // Freed in a scattered order, then everything freed: the page starts again from its
        // first block.
        for block in blocks
            .iter()
            .step_by(3)
            .chain(blocks.iter().skip(1).step_by(3))
        {
            allocator.dealloc(*block, layout);
        }
        for block in blocks.iter().skip(2).step_by(3) {
            allocator.dealloc(*block, layout);
        }
        let again: Vec<*mut u8> = (0..100).map(|_| allocator.alloc(layout)).collect();
        assert_eq!(again[0], blocks[0]);
        for pair in again.windows(2) {
            assert_eq!(pair[1] as usize - pair[0] as usize, 48);
        }
    }
}

/// How many pages of the allocator's regions are in use, found by the bytes it asked for.
#[test]
fn an_emptied_page_is_used_again_by_another_class() {
    let allocator = SizeClasses::new(Counting(std::cell::Cell::new(0)));
    let small = Layout::from_size_align(32, 8).unwrap();
    let other = Layout::from_size_align(900, 8).unwrap();
    unsafe {
        // Fill several pages of one class, then free them all but the first block.
        let per_page = CAPACITY[class_of(32)];
        let blocks: Vec<*mut u8> = (0..per_page * 6).map(|_| allocator.alloc(small)).collect();
        let pages: std::collections::HashSet<usize> =
            blocks.iter().map(|b| *b as usize & !(PAGE - 1)).collect();
        assert_eq!(pages.len(), 6);
        for block in &blocks[1..] {
            allocator.dealloc(*block, small);
        }
        let asked = allocator.backing.0.get();
        // Pages 2 to 5 are empty (the sixth is current, and the first has a block in use):
        // another class takes them without asking for memory.
        let more: Vec<*mut u8> = (0..CAPACITY[class_of(900)] * 4)
            .map(|_| allocator.alloc(other))
            .collect();
        assert_eq!(allocator.backing.0.get(), asked, "no new region was needed");
        for block in &more {
            let page = *block as usize & !(PAGE - 1);
            assert!(pages.contains(&page), "block outside the emptied pages");
        }
        for block in more {
            allocator.dealloc(block, other);
        }
        allocator.dealloc(blocks[0], small);
    }
}

#[test]
fn the_emptiest_page_is_taken_first() {
    let allocator = SizeClasses::new(System);
    let layout = Layout::from_size_align(64, 8).unwrap();
    unsafe {
        let per_page = CAPACITY[class_of(64)];
        let blocks: Vec<*mut u8> = (0..per_page * 3).map(|_| allocator.alloc(layout)).collect();
        let page_of = |b: *mut u8| b as usize & !(PAGE - 1);
        let (first, second) = (page_of(blocks[0]), page_of(blocks[per_page]));
        // The first page keeps 90% in use, the second 10%; the third is current.
        for (i, block) in blocks[..per_page].iter().enumerate() {
            if i % 10 == 0 {
                allocator.dealloc(*block, layout);
            }
        }
        for (i, block) in blocks[per_page..2 * per_page].iter().enumerate() {
            if i % 10 != 0 {
                allocator.dealloc(*block, layout);
            }
        }
        // The third page is full: the next block needs another page.
        let next = allocator.alloc(layout);
        assert_eq!(page_of(next), second, "the emptier page comes first");
        assert_ne!(page_of(next), first);
    }
}

/// The underlying allocator, counting the bytes it was asked for.
struct Counting(std::cell::Cell<usize>);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.0.set(self.0.get() + layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[test]
fn memory_stays_level_over_a_long_session() {
    let allocator = SizeClasses::new(Counting(std::cell::Cell::new(0)));
    let mut level = 0;
    for round in 0..300 {
        // Each round asks for the same sizes, as each edit of a session does.
        let mut random = Random(7);
        let mut live: Vec<(*mut u8, Layout)> = Vec::new();
        for _ in 0..2_000 {
            let layout = Layout::from_size_align(1 + random.below(MAX_SMALL), 8).unwrap();
            live.push((unsafe { allocator.alloc(layout) }, layout));
        }
        for (ptr, layout) in live.drain(..).rev() {
            unsafe { allocator.dealloc(ptr, layout) };
        }
        if round == 1 {
            level = allocator.backing.0.get();
        }
    }
    assert_eq!(
        allocator.backing.0.get(),
        level,
        "later rounds took more memory"
    );
}
