import { useEffect } from "react";
import { motion, AnimatePresence, useReducedMotion } from "framer-motion";
import { useTranslation } from "react-i18next";

interface SplashScreenProps {
  progress: number;
  onComplete: () => void;
  label?: string;
}

export function SplashScreen({ progress, onComplete, label }: SplashScreenProps) {
  const { t } = useTranslation();
  const reducedMotion = useReducedMotion();
  useEffect(() => {
    if (progress >= 100) {
      const timer = setTimeout(onComplete, 600);
      return () => clearTimeout(timer);
    }
  }, [progress, onComplete]);

  const isReady = progress >= 100;

  return (
    <AnimatePresence>
      {!isReady ? (
        <motion.div
          key="splash"
          initial={{ opacity: 1 }}
          // The app underneath is ready once this fades, so the fade must not take its clicks.
          exit={{ opacity: 0, pointerEvents: "none" }}
          transition={{ duration: reducedMotion ? 0 : 0.5 }}
          className="fixed inset-0 z-50 flex flex-col items-center justify-center bg-gray-950"
        >
          <motion.img
            src="/logo.webp"
            alt="phase.rs"
            className="mb-4 w-[160px]"
            initial={{ opacity: 0, scale: 0.8 }}
            animate={{ opacity: 1, scale: 1 }}
            transition={{ duration: 0.6, ease: "easeOut" }}
          />

          <p className="mb-6 text-sm tracking-wider text-gray-500">phase.rs</p>

          <div className="h-1 w-[200px] overflow-hidden rounded-full bg-gray-800">
            <motion.div
              className="h-full rounded-full bg-indigo-500"
              initial={{ width: 0 }}
              animate={{ width: `${progress}%` }}
              transition={{ duration: 0.2, ease: "linear" }}
            />
          </div>

          <p className="mt-3 text-xs text-gray-500">
            {isReady ? t("splash.ready") : (label ?? t("splash.loading"))}
          </p>
        </motion.div>
      ) : null}
    </AnimatePresence>
  );
}
