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
  const writes = jobs.map((job) => job.cancelled ? undefined : job.read(now));
  jobs.forEach((job, index) => {
    if (!job.cancelled) writes[index]?.();
  });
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
