import tempfile
import unittest
from pathlib import Path

from litewing_estimator import corrections
from litewing_hover import carry, load, steady, sustained_thrust, rotation


class HoverAnalysis(unittest.TestCase):
    def test_correction_totals_use_separate_clocks_and_remove_initial_offset(self):
        rows = [dict(seconds=i*.1, correction_age_ms=10, flow_corr_x=8+i*.01,
                     flow_corr_y=3, tof_corr_x=-4, tof_corr_y=5-i*.02,
                     flow_rejects=5+i, tof_rejects=0) for i in range(7)]
        html = corrections(rows, .05, .59)
        self.assertIn("Optical flow +5.0 cm",html)
        self.assertIn("Range -10.0 cm",html)
        self.assertIn("5 flow axes",html)
        self.assertIn("Legacy",corrections([{}],0,1))

    def test_dry_run_excluded(self):
        with tempfile.TemporaryDirectory() as folder:
            p = Path(folder) / "test.csv"
            p.write_text("phase\n# phase Flying (dry run)\nFlying\n")
            with self.assertRaises(ValueError):
                load(p)

    def test_carry_axis_and_scale(self):
        rows = [dict(phase="Disarmed", m1=0, m2=0, m3=0, m4=0, range=.30,
                     flow=80, yaw=0, pitch=0, roll=0, flow_sum_x=0, flow_sum_y=62*i)
                for i in range(12)]
        along, across, factor = carry(rows, "left", .50)
        self.assertAlmostEqual(along, .50, places=2)
        self.assertEqual(across, 0)
        self.assertAlmostEqual(factor, 1, places=2)
        with self.assertRaises(ValueError):
            carry(rows, "forward", .50)
        rows[5]["m2"] = 15000
        with self.assertRaises(ValueError):
            carry(rows, "left", .50)

    def test_rotation_factor_uses_signed_body_axes(self):
        rows = [dict(phase="Disarmed", seconds=i/20, flow=80, range=.3, m1=0, m2=0, m3=0, m4=0,
                     gyro_x=0, gyro_y=14, gyro_z=0, flow_sum_x=-5*i) for i in range(21)]
        self.assertAlmostEqual(rotation(rows,"pitch",1.2),1.2)
        with self.assertRaises(ValueError):
            rotation(rows,"roll",1.)

    def test_hover_excludes_motion_and_stale_readings(self):
        r = dict(seconds=2, range=.3, vx=0, vy=0, vz=0, roll=0, pitch=0,
                 thrust=34000, m1=33000, m2=34000, m3=34500, m4=35000,
                 setpoint="position", steer_forward=0, steer_left=0, steer_turn=0,
                 steer_up=0, nav_age_ms=25, attitude_age_ms=20)
        self.assertTrue(steady(r))
        rows = [{**r, "phase":"Flying", "target":.3, "seconds":2+i*.05} for i in range(24)]
        self.assertEqual(sustained_thrust(rows),34000)
        rows[10]["steer_left"] = .1
        self.assertIsNone(sustained_thrust(rows))
        for patch in (dict(steer_up=.1), dict(nav_age_ms=501), dict(setpoint="stop"),
                      dict(vz=.3), dict(roll=20), dict(m3=0)):
            self.assertFalse(steady({**r, **patch}))
