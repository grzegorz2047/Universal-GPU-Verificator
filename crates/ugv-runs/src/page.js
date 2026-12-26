const charts = [...document.querySelectorAll("svg")];
const readout = document.getElementById("readout");
let current = 0;

function show(index, svg, left, top) {
  current = Math.max(0, Math.min(data.length - 1, index));
  const [x, at, ...values] = data[current];
  for (const chart of charts) {
    const cross = chart.querySelector(".cross");
    cross.setAttribute("x1", x);
    cross.setAttribute("x2", x);
    cross.setAttribute("visibility", "visible");
  }
  readout.replaceChildren(document.createTextNode(`around ${at}`));
  names.forEach((name, i) => {
    const line = document.createElement("div");
    const key = document.createElement("span");
    key.className = `key s${i}`;
    const value = document.createElement("strong");
    value.textContent = `${values[charts.indexOf(svg)][i]} `;
    line.append(key, value, name);
    readout.append(line);
  });
  readout.hidden = false;
  readout.style.left = `${Math.min(left + 14, innerWidth - readout.offsetWidth - 8)}px`;
  readout.style.top = `${top + 14}px`;
}

function hide() {
  readout.hidden = true;
  for (const chart of charts) chart.querySelector(".cross").setAttribute("visibility", "hidden");
}

for (const svg of charts) {
  svg.addEventListener("pointermove", (e) => {
    const box = svg.getBoundingClientRect();
    const x = ((e.clientX - box.left) / box.width) * svg.viewBox.baseVal.width;
    let best = 0;
    data.forEach((row, i) => {
      if (Math.abs(row[0] - x) < Math.abs(data[best][0] - x)) best = i;
    });
    show(best, svg, e.clientX, e.clientY);
  });
  svg.addEventListener("pointerleave", hide);
  svg.addEventListener("blur", hide);
  svg.addEventListener("keydown", (e) => {
    const step = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    if (!step) return;
    e.preventDefault();
    const box = svg.getBoundingClientRect();
    show(current + step, svg, box.left + box.width / 2, box.top);
  });
}
