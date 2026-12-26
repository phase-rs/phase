type FrameWrite = () => void;
type FrameRead = (now: number) => FrameWrite | undefined;

interface FrameJob {
  read: FrameRead;
  cancelled: boolean;
}

const pending = new Set<FrameJob>();
let raf: number | null = null;

function flush(now: number) {
  raf = null;
  const jobs = [...pending];
  pending.clear();
  const writes = jobs.map((job) => job.cancelled ? undefined : guarded(() => job.read(now)));
  jobs.forEach((job, index) => {
    const write = writes[index];
    if (!job.cancelled && write) guarded(write);
  });
}

/** One flight's failure stays its own, as when each had its own frame. */
function guarded<T>(step: () => T): T | undefined {
  try {
    return step();
  } catch (error) {
    console.error(error);
    return undefined;
  }
}

/** Queue one frame. A cleanup can still cancel its write after it has been read. */
export function scheduleFlightFrame(read: FrameRead): () => void {
  const job = { read, cancelled: false };
  pending.add(job);
  raf ??= requestAnimationFrame(flush);
  return () => {
    job.cancelled = true;
    pending.delete(job);
    if (pending.size === 0 && raf !== null) {
      cancelAnimationFrame(raf);
      raf = null;
    }
  };
}
