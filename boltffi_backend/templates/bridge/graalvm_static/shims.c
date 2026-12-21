#include "{{ header }}"
{% for shim in shims %}
{{ shim.return_type }} {{ shim.name }}({% for parameter in shim.parameters %}{{ parameter.ty }} {{ parameter.name }}{% if !loop.last %}, {% endif %}{% endfor %}) {
{% for statement in shim.body %}    {{ statement }}
{% endfor %}}
{% endfor %}
