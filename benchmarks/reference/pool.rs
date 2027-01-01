struct Particle {
    x: i64,
    y: i64,
}

struct Slot {
    value: Particle,
    generation: u32,
    next: Option<usize>,
}

struct Pool {
    slots: Vec<Slot>,
    head: Option<usize>,
}

#[derive(Clone, Copy)]
struct Handle {
    owner: *const Pool,
    index: usize,
    generation: u32,
}

// Same out-of-line operations as in pool.c; the pool stays in place while handles are live.
impl Pool {
    #[inline(never)]
    fn alloc(&mut self, value: Particle) -> Handle {
        let index = if let Some(i) = self.head {
            self.head = self.slots[i].next;
            self.slots[i].value = value;
            i
        } else {
            self.slots.push(Slot {
                value,
                generation: 0,
                next: None,
            });
            self.slots.len() - 1
        };
        let slot = &mut self.slots[index];
        assert_eq!(slot.generation % 2, 0);
        slot.generation += 1;
        let generation = slot.generation;
        Handle {
            owner: self,
            index,
            generation,
        }
    }

    #[inline(never)]
    fn get(&mut self, h: Handle) -> &mut Slot {
        assert!(std::ptr::eq(h.owner, self));
        let slot = &mut self.slots[h.index];
        assert!(slot.generation == h.generation && h.generation % 2 == 1);
        slot
    }

    #[inline(never)]
    fn free(&mut self, h: Handle) {
        let head = self.head;
        let slot = self.get(h);
        slot.generation += 1;
        slot.next = head;
        self.head = Some(h.index);
    }
}

#[no_mangle]
pub extern "C" fn levy_bench(n: i64, seed: i64) -> i64 {
    let mut pool = Pool {
        slots: Vec::new(),
        head: None,
    };
    let mut sum = 0;
    for i in 0..n {
        let h = pool.alloc(Particle { x: i, y: seed });
        pool.get(h).value.x += seed;
        sum += pool.get(h).value.x * pool.get(h).value.y;
        pool.free(h);
    }
    sum
}
