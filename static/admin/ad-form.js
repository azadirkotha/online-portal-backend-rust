// Ad form: only the places that fit the chosen type (banner / box) are offered.
(() => {
  const form = document.getElementById('ad-form');
  if (!form) return;
  const radios = [...form.querySelectorAll('input[name="kind"]')];
  const slots = [...form.querySelectorAll('[data-slot-kind]')];
  const groups = [...form.querySelectorAll('.slot-group')];

  const sync = () => {
    const kind = (radios.find((r) => r.checked) || {}).value;
    slots.forEach((label) => {
      const show = label.dataset.slotKind === kind;
      label.hidden = !show;
      if (!show) label.querySelector('input').checked = false; // never keep a place of the other type
    });
    groups.forEach((g) => { g.hidden = ![...g.querySelectorAll('[data-slot-kind]')].some((l) => !l.hidden); });
  };
  radios.forEach((r) => r.addEventListener('change', sync));
  sync();
})();
