"""SafeMITM: GPUMITM2 with progressive table caps for 8GB GPUs."""
import cupy as _cp
from gpu_mitm2 import GPUMITM2

class SafeMITM(GPUMITM2):
    def build(self, pool, L, r1cap=None):
        for attr in ('r2k','r2pay','r2list','r1k','r1pay','r1list','pk','pv','pool'):
            if hasattr(self, attr):
                try: delattr(self, attr)
                except Exception: pass
        _cp.get_default_memory_pool().free_all_blocks()
        m = len(set(pool))
        caps = [r1cap] if r1cap is not None else [None, 2*m*m, m*m, max(m*m//2, 1024)]
        for cap in caps:
            try:
                return GPUMITM2.build(self, pool, L, r1cap=cap)
            except _cp.cuda.memory.OutOfMemoryError:
                _cp.get_default_memory_pool().free_all_blocks()
        raise MemoryError("gpu mitm OOM")
