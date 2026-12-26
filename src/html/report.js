for (const time of document.querySelectorAll("time[data-unix]")) {
  time.textContent = new Date(time.dataset.unix * 1000).toLocaleString();
}

// Click a column's name to sort by it, and again to turn it round.
for (const button of document.querySelectorAll(".results th button")) {
  button.addEventListener("click", () => {
    const head = button.parentElement;
    const column = head.cellIndex;
    const down = head.getAttribute("aria-sort") === "ascending";
    for (const other of head.parentElement.cells) other.removeAttribute("aria-sort");
    head.setAttribute("aria-sort", down ? "descending" : "ascending");
    const value = (row) => row.cells[column].dataset.sort ?? row.cells[column].textContent;
    const body = head.closest("table").tBodies[0];
    const rows = [...body.rows].sort((a, b) =>
      value(a).localeCompare(value(b), "en", { numeric: true }));
    body.append(...(down ? rows.reverse() : rows));
  });
}

// One tooltip for every mark, shown under the pointer or at the focused mark.
const tip = document.getElementById("tip");
const show = (mark, x, y) => {
  tip.textContent = mark.dataset.tip;
  tip.hidden = false;
  const { width, height } = tip.getBoundingClientRect();
  tip.style.left = `${Math.max(8, Math.min(x + 12, innerWidth - width - 8))}px`;
  tip.style.top = `${y - height - 12 < 8 ? y + 16 : y - height - 12}px`;
};
const hide = () => { tip.hidden = true; };
for (const mark of document.querySelectorAll("[data-tip]")) {
  mark.addEventListener("pointermove", (event) => show(mark, event.clientX, event.clientY));
  mark.addEventListener("pointerleave", hide);
  mark.addEventListener("focus", () => {
    const { left, top } = mark.getBoundingClientRect();
    show(mark, left, top);
  });
  mark.addEventListener("blur", hide);
}
addEventListener("scroll", hide, { passive: true });
