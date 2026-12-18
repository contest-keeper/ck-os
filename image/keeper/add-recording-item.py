"""Add the recording, countdown and battery items (xfce4-genmon-plugin) to the XFCE panel."""

import sys
from pathlib import Path
import xml.etree.ElementTree as ET

config = sys.argv[1]
panel = ET.parse(config)
plugins = panel.find("./property[@name='plugins']")
ids = panel.find(".//property[@name='plugin-ids']")
if plugins is None or ids is None:
    sys.exit("add-recording-item: the panel file has no plugins or plugin-ids")

last_id = max(int(p.get("name").removeprefix("plugin-")) for p in plugins)
items = (("/usr/local/bin/ck-recording-indicator", 5000), ("/usr/local/bin/ck-countdown --line", 1000),
         ("/usr/local/bin/ck-battery", 15000))
for new_id, (command, period) in enumerate(items, last_id + 1):
    plugin = ET.SubElement(plugins, "property", name=f"plugin-{new_id}", type="string", value="genmon")
    ET.SubElement(plugin, "property", name="command", type="string", value=command)
    ET.SubElement(plugin, "property", name="use-label", type="bool", value="false")
    ET.SubElement(plugin, "property", name="update-period", type="int", value=str(period))
    ET.SubElement(ids, "value", type="int", value=str(new_id))

    # xfce4-genmon-plugin 4.1 (Ubuntu Noble) reads its settings from genmon-<id>.rc, not from xfconf.
    rc = Path(config).with_name(f"genmon-{new_id}.rc")
    rc.write_text(f"Command={command}\nUseLabel=0\nUpdatePeriod={period}\n", encoding="utf-8")

ET.indent(panel)
panel.write(config, encoding="utf-8", xml_declaration=True)
