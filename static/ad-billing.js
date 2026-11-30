(function () {
  var form = document.getElementById('ad-form');
  if (!form) return;
  var radios = form.querySelectorAll('input[name="billing_type"]');
  var rateField = form.querySelector('[data-rate-field]');
  var rateUnit = form.querySelector('[data-rate-unit]');
  var rateInput = form.querySelector('#rate');
  if (!radios.length || !rateField || !rateInput) return;

  function sync() {
    var cur = form.querySelector('input[name="billing_type"]:checked');
    var type = cur ? cur.value : 'none';
    rateField.hidden = type === 'none';
    rateInput.required = type !== 'none';
    if (cur && rateUnit) rateUnit.textContent = cur.getAttribute('data-rate-label') || 'Rate';
  }

  for (var i = 0; i < radios.length; i++) radios[i].addEventListener('change', sync);
  sync();
})();