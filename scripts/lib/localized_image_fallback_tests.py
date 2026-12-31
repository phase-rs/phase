#!/usr/bin/env python3
import importlib.util
import json
import tempfile
import unittest
from pathlib import Path


SPEC = importlib.util.spec_from_file_location(
    "localized_image_fallback",
    Path(__file__).with_name("localized-image-fallback.py"),
)
MODULE = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(MODULE)


def face(url: str) -> dict[str, str]:
    return {size: f"{url}-{size}" for size in MODULE.IMAGE_SIZES}


def card(card_id: str, language: str, oracle: str, name: str, **fields: object) -> dict[str, object]:
    value: dict[str, object] = {
        "object": "card",
        "id": card_id,
        "lang": language,
        "oracle_id": oracle,
        "layout": "normal",
        "name": name,
        "image_status": "highres_scan",
    }
    value.update(fields)
    return value


class LocalizedImageFallbackTests(unittest.TestCase):
    def test_simplified_chinese_fallback_preserves_exact_and_excludes_traditional(self) -> None:
        english = card("en-missing", "en", "forest", "Forest")
        simplified = card("zhs-forest", "zhs", "forest", "Forest",
                          image_uris=face("simplified"))
        traditional = card("zht-forest", "zht", "forest", "Forest",
                           released_at="2099-01-01", image_uris=face("traditional"))
        english_only_traditional = card("en-traditional-only", "en", "island", "Island")
        traditional_only = card("zht-island", "zht", "island", "Island",
                                image_uris=face("traditional-island"))
        self.assertIsNotNone(MODULE.card_identity(english))
        self.assertEqual(MODULE.card_identity(english), MODULE.card_identity(simplified))
        self.assertEqual(MODULE.card_identity(english), MODULE.card_identity(traditional))
        self.assertEqual(MODULE.card_identity(english_only_traditional),
                         MODULE.card_identity(traditional_only))
        self.assertEqual(MODULE.exact_faces(simplified), [face("simplified")])
        self.assertEqual(MODULE.exact_faces(traditional_only), [face("traditional-island")])
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            map_path = root / "scryfall-images.v2.zh.json"
            exact = {"en-exact": {"id": "zhs-exact", "faces": [face("exact")]}}
            map_path.write_text(json.dumps(exact), encoding="utf-8")
            bulk = root / "all-cards.json"
            bulk.write_text(json.dumps([
                english, card("en-exact", "en", "forest", "Forest"), simplified,
                traditional, english_only_traditional, traditional_only,
            ]), encoding="utf-8")

            self.assertEqual(MODULE.augment_maps(bulk, root), {"zh": 1})
            result = json.loads(map_path.read_text(encoding="utf-8"))
            self.assertEqual(result["en-missing"],
                             {"id": "zhs-forest", "faces": [face("simplified")], "oracle_id": "forest"})
            self.assertEqual(result["en-exact"], {**exact["en-exact"], "oracle_id": "forest"})
            self.assertNotIn("en-traditional-only", result)

    def test_exact_wins_and_matching_candidates_preserve_faces(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            output = root / "output"
            output.mkdir()
            exact = {
                "en-exact": {"id": "ja-exact", "faces": [face("exact")]},
            }
            (output / "scryfall-images.v2.ja.json").write_text(json.dumps(exact), encoding="utf-8")
            (output / "scryfall-images.v2.de.json").write_text("{}", encoding="utf-8")
            cards = [
                card("en-exact", "en", "forest", "Forest"),
                card("en-missing", "en", "forest", "Forest"),
                card("ja-forest", "ja", "forest", "Forest", games=["paper"], image_uris=face("forest")),
                card(
                    "en-dfc", "en", "dfc", "Front", layout="transform",
                    card_faces=[{"name": "Front"}, {"name": "Back"}],
                ),
                card(
                    "ja-dfc", "ja", "dfc", "Front", layout="transform",
                    card_faces=[{"name": "Front", "image_uris": face("front")},
                                {"name": "Back", "image_uris": face("back")}],
                ),
                card(
                    "en-root", "en", "root", "Spell", layout="adventure",
                    card_faces=[{"name": "Spell"}, {"name": "Creature"}],
                ),
                card(
                    "ja-root", "ja", "root", "Spell", layout="adventure",
                    card_faces=[{"name": "Spell"}, {"name": "Creature"}],
                    image_uris=face("root"),
                ),
                card(
                    "en-missing-art", "en", "missing-art", "Missing",
                ),
                card(
                    "ja-missing-art", "ja", "missing-art", "Missing",
                    image_status="missing", image_uris=face(MODULE.PLACEHOLDER_URL),
                ),
                card("en-placeholder", "en", "placeholder", "Placeholder"),
                card("ja-placeholder", "ja", "placeholder", "Placeholder",
                     image_status="placeholder", image_uris=face("not-soon.jpg")),
            ]
            bulk = root / "all-cards.json"
            bulk.write_text(json.dumps(cards), encoding="utf-8")

            self.assertEqual(MODULE.augment_maps(bulk, output), {"de": 0, "ja": 3})
            result = json.loads((output / "scryfall-images.v2.ja.json").read_text(encoding="utf-8"))
            self.assertEqual(result["en-exact"], {**exact["en-exact"], "oracle_id": "forest"})
            self.assertEqual(result["en-missing"]["id"], "ja-forest")
            self.assertEqual(result["en-dfc"]["faces"][1]["normal"], "back-normal")
            self.assertEqual(result["en-root"]["faces"], [face("root")])
            self.assertNotIn("en-missing-art", result)
            self.assertNotIn("en-placeholder", result)
            self.assertNotIn("en-missing", json.loads((output / "scryfall-images.v2.de.json").read_text()))

    def test_reversible_cards_match_ordered_face_oracle_ids(self) -> None:
        faces = [{"name": "Front", "oracle_id": "front", "image_uris": face("front")},
                 {"name": "Back", "oracle_id": "back", "image_uris": face("back")}]
        english = card("en-reversible", "en", "unused", "Front // Back",
                       layout="reversible_card", card_faces=faces)
        del english["oracle_id"]
        japanese = dict(english, id="ja-reversible", lang="ja")
        wrong_back = dict(japanese, id="ja-wrong", released_at="2099-01-01",
                          card_faces=[faces[0], dict(faces[1], oracle_id="other")])
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            map_path = root / "scryfall-images.v2.ja.json"
            map_path.write_text("{}", encoding="utf-8")
            bulk = root / "all-cards.json"
            bulk.write_text(json.dumps([english, japanese, wrong_back]), encoding="utf-8")
            self.assertEqual(MODULE.augment_maps(bulk, root), {"ja": 1})
            result = json.loads(map_path.read_text(encoding="utf-8"))["en-reversible"]
            self.assertEqual(result["id"], "ja-reversible")
            self.assertEqual(result["faces"], [face("front"), face("back")])
            self.assertEqual(result["oracle_id"], "front")
        self.assertIsNone(MODULE.card_identity(dict(english, card_faces=[])))
        self.assertIsNone(MODULE.card_identity(dict(english, card_faces=[{"name": "Front"}])))

    def test_every_entry_is_stamped_with_its_printings_oracle(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            map_path = root / "scryfall-images.v2.ja.json"
            # An MTGJSON foreign-only printing: the map key is a Japanese record.
            exact = {"ja-only": {"id": "ja-only", "faces": [face("foreign")]}}
            map_path.write_text(json.dumps(exact), encoding="utf-8")
            bulk = root / "all-cards.json"
            bulk.write_text(json.dumps([
                card("ja-only", "ja", "foreign", "Foreign", image_uris=face("foreign")),
                card("en-a", "en", "o", "Shared"),
                card("en-b", "en", "o", "Shared"),
                card("ja-o", "ja", "o", "Shared", image_uris=face("shared")),
            ]), encoding="utf-8")

            self.assertEqual(MODULE.augment_maps(bulk, root), {"ja": 2})
            result = json.loads(map_path.read_text(encoding="utf-8"))
            self.assertEqual(result["ja-only"], {**exact["ja-only"], "oracle_id": "foreign"})
            # Both English printings are filled from the one Japanese candidate,
            # and each carries its own stamp.
            for printing in ("en-a", "en-b"):
                self.assertEqual(result[printing],
                                 {"id": "ja-o", "faces": [face("shared")], "oracle_id": "o"})

    def test_a_key_without_a_bulk_oracle_publishes_nothing(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            map_path = root / "scryfall-images.v2.ja.json"
            original = json.dumps({"en-ghost": {"id": "ja-ghost", "faces": [face("ghost")]}})
            map_path.write_text(original, encoding="utf-8")
            marker = root / "scryfall-images.v2.fallback.json"
            bulk = root / "all-cards.json"
            cards = [card("en-forest", "en", "forest", "Forest")]
            bulk.write_text(json.dumps(cards), encoding="utf-8")

            with self.assertRaises(ValueError) as raised:
                MODULE.augment_maps(bulk, root)
            self.assertIn("en-ghost", str(raised.exception))
            self.assertEqual(map_path.read_text(encoding="utf-8"), original)
            self.assertFalse(marker.exists())

            # Reach guard: the same fixture with the key's own record succeeds.
            bulk.write_text(json.dumps([*cards, card("en-ghost", "en", "ghost", "Ghost")]),
                            encoding="utf-8")
            self.assertEqual(MODULE.augment_maps(bulk, root), {"ja": 0})
            self.assertEqual(json.loads(map_path.read_text(encoding="utf-8"))["en-ghost"]["oracle_id"],
                             "ghost")
            self.assertTrue(marker.exists())

    def test_shard_files_are_not_locale_maps(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "scryfall-images.v2.ja.json").write_text("{}", encoding="utf-8")
            (root / "scryfall-images.v2.ja.shard-0.json").write_text("{}", encoding="utf-8")
            self.assertEqual(set(MODULE._maps(root, "v2")), {"ja"})

    def test_stream_boundaries_and_incomplete_input_do_not_publish(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            valid = root / "valid.json"
            valid.write_text('[{"object":"card"}, {"object":"card"}]', encoding="utf-8")
            self.assertEqual(list(MODULE.stream_json_array(valid, chunk_size=2)), [{"object": "card"}, {"object": "card"}])
            empty = root / "empty.json"
            empty.write_text("[ ]", encoding="utf-8")
            self.assertEqual(list(MODULE.stream_json_array(empty, chunk_size=1)), [])
            malformed = root / "malformed.json"
            malformed.write_text('[{"object":"card"}', encoding="utf-8")
            with self.assertRaises(MODULE.JsonArrayError):
                list(MODULE.stream_json_array(malformed, chunk_size=2))

            output = root / "output"
            output.mkdir()
            map_path = output / "scryfall-images.v2.ja.json"
            map_path.write_text("{}", encoding="utf-8")
            with self.assertRaises(MODULE.JsonArrayError):
                MODULE.augment_maps(malformed, output)
            self.assertEqual(map_path.read_text(encoding="utf-8"), "{}")
            self.assertFalse((output / "scryfall-images.v2.fallback.json").exists())


if __name__ == "__main__":
    unittest.main()
