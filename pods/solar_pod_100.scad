// solar_pod_100.scad — Parametric OpenSCAD Chassis for the Nairobi 100-Laptop Zero-UPS Solar Micro-Datacenter Pod
// Fabricable locally in Nairobi with 18mm plywood / 1.5mm laser-cut sheet metal + M6 threaded rods.
// Holds 100 salvaged corporate laptop motherboards (ThinkPad T480 / Latitude 5400) + their healthy batteries
// (free 2-4h UPS against KPLC outages!), 2x 48-port Gigabit/10GbE uplink switches, 3kW solar inverter,
// and push-pull 120mm airflow plenum (~2.2 kW sustained load).

$fn = 32;

// Parameters (mm)
tiers = 4;               // 4 vertical tiers x 25 slots = 100 laptops
slots_per_tier = 25;
slot_pitch = 30;         // 30mm pitch allows 18mm laptop/board + 12mm convective airflow channel
bay_width = slots_per_tier * slot_pitch + 40; // 790mm
bay_depth = 380;         // fits 14" motherboard + battery + rear RJ45/USB-C PD cable channel
tier_height = 260;       // fits 14" laptop standing vertically on spine
wall = 18;               // 18mm marine plywood or folded steel frame
base_inverter_h = 260;   // bottom bay for 3kW hybrid solar inverter + 48V LiFePO4 buffer + 2x 48-port switches

total_h = base_inverter_h + tiers * tier_height + wall * 2;

module outer_frame() {
  color("SlateGray") {
    // Left & right structural side panels
    cube([wall, bay_depth, total_h]);
    translate([bay_width - wall, 0, 0]) cube([wall, bay_depth, total_h]);
    // Base & top plates
    cube([bay_width, bay_depth, wall]);
    translate([0, 0, total_h - wall]) cube([bay_width, bay_depth, wall]);
  }
}

module shelf(z_pos) {
  color("BurlyWood")
    translate([wall, 0, z_pos])
      cube([bay_width - 2 * wall, bay_depth, wall]);
}

module laptop_slot_bay(z_pos) {
  for (i = [0 : slots_per_tier - 1]) {
    x = wall + 12 + i * slot_pitch;
    // Vertical laptop / salvaged motherboard + battery sled
    color([0.15, 0.75, 0.55, 0.85])
      translate([x, 25, z_pos + wall + 4])
        cube([16, 250, 215]);
    // Slotted aluminum guide fin
    color("Silver")
      translate([x + 18, 20, z_pos + wall])
        cube([2, 260, 14]);
  }
}

module rear_airflow_fans(z_pos) {
  // 5x 120mm 12V high-static-pressure exhaust fans per tier (pulling air across every laptop!)
  for (f = [0 : 4]) {
    fx = wall + 75 + f * 150;
    color("DarkSlateGray")
      translate([fx, bay_depth - 26, z_pos + wall + 120])
        rotate([90, 0, 0])
          difference() {
            cylinder(h = 25, r = 58, center = true);
            cylinder(h = 28, r = 52, center = true);
          }
  }
}

module base_power_and_switching() {
  // 2x 48-port Gigabit + 10GbE SFP+ ToR switches (top of base bay)
  color("DodgerBlue") {
    translate([wall + 20, 20, wall + 155]) cube([440, 240, 44]);
    translate([wall + 20, 20, wall + 205]) cube([440, 240, 44]);
  }
  // 3kW Hybrid Solar MPPT Inverter + USB-C PD 65W DC busbars (zero AC-DC double conversion!)
  color("Gold")
    translate([wall + 480, 20, wall + 20])
      cube([250, 320, 200]);
  // 4x Optional Hybrid Speculative-Draft GPU Nodes (e.g. used RTX 3090/4090 mini-rigs)
  color("MediumPurple")
    translate([wall + 20, 20, wall + 20])
      cube([440, 320, 120]);
}

// Assemble full 100-Laptop Solar Micro-Datacenter Pod
outer_frame();
base_power_and_switching();
for (t = [0 : tiers - 1]) {
  zt = base_inverter_h + t * tier_height;
  shelf(zt);
  laptop_slot_bay(zt);
  rear_airflow_fans(zt);
}
