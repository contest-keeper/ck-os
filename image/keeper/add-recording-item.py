"""Add the "Recording" item (xfce4-genmon-plugin) to the XFCE panel."""

import sys
from pathlib import Path
import xml.etree.ElementTree as ET

config = sys.argv[1]
panel = ET.parse(config)
plugins = panel.find("./property[@name='plugins']")
ids = panel.find(".//property[@name='plugin-ids']")
if plugins is None or ids is None:
    sys.exit("add-recording-item: the panel file has no plugins or plugin-ids")

new_id = max(int(p.get("name").removeprefix("plugin-")) for p in plugins) + 1
plugin = ET.SubElement(plugins, "property", name=f"plugin-{new_id}", type="string", value="genmon")
ET.SubElement(plugin, "property", name="command", type="string", value="/usr/local/bin/ck-recording-indicator")
ET.SubElement(plugin, "property", name="use-label", type="bool", value="false")
ET.SubElement(plugin, "property", name="update-period", type="int", value="5000")
ET.SubElement(ids, "value", type="int", value=str(new_id))

# xfce4-genmon-plugin 4.1 (Ubuntu Noble) reads its settings from genmon-<id>.rc, not from xfconf.
rc = Path(config).with_name(f"genmon-{new_id}.rc")
rc.write_text("Command=/usr/local/bin/ck-recording-indicator\nUseLabel=0\nUpdatePeriod=5000\n", encoding="utf-8")

ET.indent(panel)
panel.write(config, encoding="utf-8", xml_declaration=True)
