import { render } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { OwnPointer } from "./OwnPointer";

describe("OwnPointer", () => {
  it("draws a dot on a see-through page", () => {
    const { container, unmount } = render(<OwnPointer />);
    expect(container.querySelector(".own-pointer")).not.toBeNull();
    expect(document.documentElement.classList.contains("overlay-document")).toBe(true);
    unmount();
    expect(document.documentElement.classList.contains("overlay-document")).toBe(false);
  });
});
