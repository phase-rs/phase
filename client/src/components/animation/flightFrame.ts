type FrameWrite = () => void;
type FrameRead = (now: number) => FrameWrite | undefined;
type TimedWrite = (now: number) => void;

interface FrameJob {
  read: FrameRead;
  cancelled: boolean;
}

const pending = new Set<FrameJob>();
let raf: number | null = null;
let afterReads: TimedWrite[] | undefined;

function flush(now: number) {
  raf = null;
  const jobs = [...pending];
  pending.clear();
  const trailing: TimedWrite[] = [];
  afterReads = trailing;
  const writes = jobs.map((job) => job.cancelled ? undefined : guarded(() => job.read(now)));
  afterReads = undefined;
  jobs.forEach((job, index) => {
    const write = writes[index];
    if (!job.cancelled && write) guarded(write);
  });
  for (const write of trailing) guarded(() => write(now));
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

/** Work discovered by a read can still join this frame's write pass. */
export function scheduleFlightWrite(write: TimedWrite): () => void {
  if (afterReads) {
    let cancelled = false;
    afterReads.push((now) => { if (!cancelled) write(now); });
    return () => { cancelled = true; };
  }
  let cancelWrite: (() => void) | undefined;
  const cancelFrame = scheduleFlightFrame(() => {
    cancelWrite = scheduleFlightWrite(write);
    return undefined;
  });
  return () => {
    cancelFrame();
    cancelWrite?.();
  };
}
