import { useEffect } from "react";

/**
 * The app's own pointer: a dot, alone in a small click-through window that the app moves to where the head faces.
 * The window does all the moving; this only draws.
 */
export function OwnPointer() {
  useEffect(() => {
    document.documentElement.classList.add("overlay-document");
    return () => document.documentElement.classList.remove("overlay-document");
  }, []);
  return (
    <main className="own-pointer-shell" aria-hidden="true">
      <span className="own-pointer" />
    </main>
  );
}
