import com.fasterxml.jackson.databind.*;
import com.fasterxml.jackson.databind.json.JsonMapper;
import com.fasterxml.jackson.datatype.jdk8.Jdk8Module;
import com.stellarcompact.engine.action.*;
import com.stellarcompact.engine.config.*;
import com.stellarcompact.engine.hash.StateHasher;
import com.stellarcompact.engine.kardashev.KardashevCalculator;
import com.stellarcompact.engine.rng.*;
import com.stellarcompact.engine.state.*;
import com.stellarcompact.engine.validation.*;
import java.nio.file.*;
import java.util.List; import java.util.Map; import java.util.Set; import java.util.Optional; import java.util.HexFormat;
import com.stellarcompact.engine.state.ResourceBundle;

/**
 * Dumps reference vectors from the ORIGINAL Java engine (state/action JSON and
 * canonical hashes, RNG streams, Double.toString digests, Kardashev values,
 * balance-profile hashes and Jackson strictness probes). The Rust tests assert
 * these values exactly. Regenerate with regen_java_reference.sh.
 */
public class JavaReferenceDump {
    static final ObjectMapper M = JsonMapper.builder().addModule(new Jdk8Module())
            .enable(DeserializationFeature.FAIL_ON_UNKNOWN_PROPERTIES).build();

    static GameState sampleState() {
        FactionId fA = new FactionId("faction-A");
        FactionId fB = new FactionId("faction-B");
        SystemId sHome = new SystemId("sys-home");
        SystemId sFrontier = new SystemId("sys-frontier");
        PlanetId pCradle = new PlanetId("planet-cradle");
        Faction factionA = new Faction(fA, "Aurelian Concord", 12.5, new ResourceBundle(100, 80, 60, 20, 5),
                Map.of(new TechId("improvedExtraction"), new TechProgress(new TechId("improvedExtraction"), TechStatus.UNLOCKED, 0),
                        new TechId("capitalDoctrine"), new TechProgress(new TechId("capitalDoctrine"), TechStatus.RESEARCHING, 3)));
        Faction factionB = new Faction(fB, "Vael Hegemony", -4.0, new ResourceBundle(40, 200, 10, 0, 0), Map.of());
        Planet cradle = new Planet(pCradle, Biome.OCEANIC, 4, 12_000,
                List.of(new Building(0, BuildingType.FARM, BuildingStatus.ACTIVE, 0),
                        new Building(1, BuildingType.SHIPYARD, BuildingStatus.UNDER_CONSTRUCTION, 2)));
        ActiveSystem home = new ActiveSystem(sHome, "Home Reach", new Coords(10, -7), Optional.of(fA), List.of(cradle), 12_000, 1.0);
        ActiveSystem frontier = new ActiveSystem(sFrontier, "Cold Verge", new Coords(33, 4), Optional.empty(), List.of(), 0, 1.0);
        Fleet parked = new Fleet(new FleetId("fleet-1"), fA, Optional.of(sHome), Optional.empty(), FleetStance.DEFENSIVE,
                List.of(new Ship("corvette", 6), new Ship("scout", 1)));
        Fleet enroute = new Fleet(new FleetId("fleet-2"), fA, Optional.empty(), Optional.of(List.of(sHome, sFrontier)),
                FleetStance.AGGRESSIVE, List.of(new Ship("cruiser", 3)));
        Treaty treaty = new Treaty(new TreatyId("treaty-1"), TreatyType.NON_AGGRESSION, List.of(fA, fB), Map.of("duration", "50"), 5, 55, TreatyStatus.ACTIVE);
        Route route = new Route(new RouteId("route-1"), fA, sHome, sFrontier, RouteKind.COMMERCIAL,
                List.of(PhysicalResource.MINERALS, PhysicalResource.ENERGY), 12.0, RouteStatus.ACTIVE);
        MarketOrder order = new MarketOrder(new MarketOrderId("order-1"), sHome, fB, MarketSide.BUY, PhysicalResource.FOOD, 50, 3.25, 7, 20, Optional.of(fA), OrderStatus.OPEN);
        return new GameState(987654321L, 7, GameStatus.RUNNING, "small-default", 1,
                Map.of(fA, factionA, fB, factionB), Map.of(sHome, home, sFrontier, frontier),
                Map.of(parked.id(), parked, enroute.id(), enroute), Map.of(treaty.id(), treaty),
                Map.of(route.id(), route), Map.of(order.id(), order), Set.of(new WarState(fB, fA, 3L)));
    }

    static AgentResponse sampleResponse() {
        FactionId fA = new FactionId("faction-A"); FactionId fB = new FactionId("faction-B");
        SystemId sHome = new SystemId("sys-home"); SystemId sFrontier = new SystemId("sys-frontier");
        FleetId fleet = new FleetId("fleet-1"); PlanetId planet = new PlanetId("planet-cradle");
        List<Action> actions = List.of(
                new Action.Explore(sFrontier), new Action.Colonize(planet, fleet),
                new Action.Build(planet, 2, BuildingType.SHIPYARD), new Action.Research(new TechId("improvedExtraction")),
                new Action.Terraform(planet), new Action.BuildFleet(sHome, "cruiser"),
                new Action.MoveFleet(fleet, List.of(sHome, sFrontier), sFrontier),
                new Action.EstablishRoute(sHome, sFrontier, RouteKind.COMMERCIAL, List.of(PhysicalResource.MINERALS, PhysicalResource.ENERGY), 12.0),
                new Action.SendMessage(fB, "Trade?"),
                new Action.ProposeTrade(fB, new ResourceBundle(10, 0, 0, 0, 0), new ResourceBundle(0, 8, 0, 0, 0), Optional.of(5)),
                new Action.AcceptTrade(new MarketOrderId("offer-1")), new Action.DeclineTrade(new MarketOrderId("offer-2")),
                new Action.WithdrawTrade(new MarketOrderId("offer-3")),
                new Action.ProposeTreaty(fB, TreatyType.NON_AGGRESSION, Map.of("clause", "no-raid"), Optional.of(50)),
                new Action.AcceptTreaty(new TreatyId("treaty-1")), new Action.DeclineTreaty(new TreatyId("treaty-2")),
                new Action.BreakTreaty(new TreatyId("treaty-3")), new Action.Tribute(fB, new ResourceBundle(0, 0, 5, 0, 0)),
                new Action.DemandTribute(fB, new ResourceBundle(0, 0, 0, 3, 0), Optional.of("or war")),
                new Action.DeclareWar(fB), new Action.Attack(fleet, new AttackTarget.OnSystem(sFrontier)),
                new Action.Attack(fleet, new AttackTarget.OnFleet(new FleetId("enemy-fleet"))),
                new Action.Blockade(fleet, new BlockadeTarget.OnRoute(new RouteId("route-1"))),
                new Action.Blockade(fleet, new BlockadeTarget.OnSystem(sFrontier)),
                new Action.Raid(fleet, new RouteId("route-2")), new Action.Espionage(fB, EspionageOperation.STEAL_INTEL),
                new Action.Hold(),
                new Action.ProposeTrade(fB, new ResourceBundle(1.5, 0, 0, 0, 0), new ResourceBundle(0, 8, 0, 0, 0), Optional.empty()),
                new Action.DemandTribute(fB, new ResourceBundle(0, 0, 0, 3, 0), Optional.empty()),
                new UnknownAction("WarpJump"));
        List<AgentResponse.Message> messages = List.of(new AgentResponse.Message(fB, "Greetings from faction A."), new AgentResponse.Message(fA, "Note to self."));
        return AgentResponse.now(messages, actions);
    }

    static void tryParse(String label, String json, Class<?> c) {
        try { Object o = M.readValue(json, c); System.out.println("PARSE " + label + " OK " + o); }
        catch (Exception e) { System.out.println("PARSE " + label + " FAIL " + e.getClass().getSimpleName()); }
    }

    public static void main(String[] a) throws Exception {
        GameState s = sampleState();
        System.out.println("STATE_JSON " + M.writeValueAsString(s));
        System.out.println("STATE_CANON " + StateHasher.canonical(s));
        System.out.println("STATE_HASH " + StateHasher.sha256Hex(s));
        System.out.println("STATE_RT " + s.equals(M.readValue(M.writeValueAsString(s), GameState.class)));
        AgentResponse r = sampleResponse();
        System.out.println("RESP_JSON " + M.writeValueAsString(r));
        System.out.println("RESP_CANON " + StateHasher.canonical(r));
        System.out.println("RESP_HASH " + StateHasher.sha256Hex(r));
        System.out.println("VALID_JSON " + M.writeValueAsString(ValidationResult.valid()));
        System.out.println("REJ_JSON " + M.writeValueAsString(ValidationResult.rejectTreaty(RejectionReason.TREATY_FORBIDS, new TreatyId("t1"), "msg")));
        System.out.println("REJ_CANON " + StateHasher.canonical(ValidationResult.rejectTreaty(RejectionReason.TREATY_FORBIDS, new TreatyId("t1"), "msg")));
        // doubles
        double[] ds = {0.0, -0.0, 1.0, -1.0, 0.1, 0.5, 12.5, 100.0, 1e-3, 9.999e-4, 1e7, 9999999.0, 1.0E7+1, 1.5e26, 2e36, 1e15, 5e10, 3.25, 0.30000000000000004,
                Double.MIN_VALUE, Double.MAX_VALUE, Double.MIN_NORMAL, 1e21, 1e22, 1e23, 123456789.125, 0.001, 0.00123, 4.35, 2.0E-3, 1.0E-5, 9007199254740993.0, 1/3.0,
                Double.NaN, Double.POSITIVE_INFINITY, Double.NEGATIVE_INFINITY, 2.5e-5, 1234567.0, 12345678.0, 0.7309946712133214, 5e-324, 1.7976931348623157E308, 2.2250738585072014E-308, 8.41E21, 2.0E-323};
        StringBuilder sb = new StringBuilder();
        for (double d : ds) sb.append(Long.toHexString(Double.doubleToRawLongBits(d))).append('=').append(Double.toString(d)).append(';');
        System.out.println("DOUBLES " + sb);
        DeterministicRng rng = DeterministicRng.fromSeed(20260101L);
        java.security.MessageDigest md = java.security.MessageDigest.getInstance("SHA-256");
        StringBuilder first = new StringBuilder();
        for (int i = 0; i < 200000; i++) {
            long bits = rng.nextLong();
            double d = (i % 4 == 0) ? Double.longBitsToDouble(bits) : (i % 4 == 1) ? rng.nextDouble() * 1e9 : (i % 4 == 2) ? (double) (bits >> 40) / 1000.0 : rng.nextDouble() * 1e-6;
            String t = Double.toString(d) + "\n";
            md.update(t.getBytes("UTF-8"));
            if (i < 8) first.append(t.trim()).append(';');
        }
        System.out.println("DOUBLE_STREAM_FIRST " + first);
        System.out.println("DOUBLE_STREAM_SHA " + HexFormat.of().formatHex(md.digest()));
        // tie-prone classes: halves near 2^43..2^53, subnormals, powers of two, money-like
        DeterministicRng tr = DeterministicRng.fromSeed(77L);
        java.security.MessageDigest tmd = java.security.MessageDigest.getInstance("SHA-256");
        for (int i = 0; i < 300000; i++) {
            long bits = tr.nextLong();
            double d;
            switch (i % 6) {
                case 0: d = (double) (bits >> 11) / 1024.0; break;
                case 1: d = (double) (bits >> 14) * 0.5; break;
                case 2: d = Double.longBitsToDouble(bits & 0x000FFFFFFFFFFFFFL); break;
                case 3: d = Math.scalb(1.0, (int) (bits % 1070)) * (1.0 + ((bits >>> 60) == 0 ? 0 : Math.ulp(1.0) * ((bits >>> 62) - 1))); break;
                case 4: d = (double) (bits % 100000000L) / 100.0; break;
                default: d = Double.longBitsToDouble((bits & 0x800FFFFFFFFFFFFFL) | ((1023L + 40 + (bits >>> 60)) << 52));
            }
            tmd.update((Double.toString(d) + "\n").getBytes("UTF-8"));
        }
        System.out.println("DOUBLE_TIES_SHA " + HexFormat.of().formatHex(tmd.digest()));
        // rng extras
        DeterministicRng g = SeedDerivation.rng(0x0123456789ABCDEFL, 7L, SaltDomain.COMBAT, 42L);
        StringBuilder rs = new StringBuilder();
        for (int i = 0; i < 6; i++) rs.append(g.nextLong(1_000_000_007L)).append(',');
        for (int i = 0; i < 6; i++) rs.append(g.nextInt()).append(',');
        for (int i = 0; i < 6; i++) rs.append(g.nextInt(Integer.MAX_VALUE)).append(',');
        for (int i = 0; i < 6; i++) rs.append(g.nextLong(Long.MAX_VALUE - 5)).append(',');
        for (int i = 0; i < 6; i++) rs.append(g.nextInt(3)).append(',');
        System.out.println("RNG_EXTRA " + rs);
        StringBuilder ss = new StringBuilder();
        for (SaltDomain d : SaltDomain.values()) ss.append(d.name()).append('=').append(d.salt(7L)).append('/').append(d.salt("clé-π-𝔘")).append(',');
        System.out.println("SALTS " + ss + " hs=" + SaltDomain.hashString("") + " mix=" + SeedDerivation.mix(-1L) + " derive=" + SeedDerivation.derive(-5L, Long.MIN_VALUE, 99L));
        // profile + kardashev
        String small = Files.readString(Path.of(a[0], "small-default.json"));
        BalanceProfile p = BalanceProfileLoader.parse(small);
        FactionId fa = new FactionId("a");
        for (BuildingType bt : new BuildingType[]{BuildingType.DYSON_SWARM, BuildingType.BLACK_HOLE_TAP, BuildingType.SOLAR_ARRAY}) {
            Building b = new Building(0, bt, BuildingStatus.ACTIVE, 0);
            Planet planet = new Planet(new PlanetId("p1"), Biome.OCEANIC, 4, 1000, List.of(b));
            ActiveSystem sys = new ActiveSystem(new SystemId("s1"), "Sys", new Coords(0, 0), Optional.of(fa), List.of(planet), 1000, 1.0);
            Faction f = new Faction(fa, "F", 0.0, new ResourceBundle(0, 0, 0, 0, 0),
                    Map.of(new TechId("planetaryUnification"), new TechProgress(new TechId("planetaryUnification"), TechStatus.UNLOCKED, 0),
                           new TechId("stellarMastery"), new TechProgress(new TechId("stellarMastery"), TechStatus.UNLOCKED, 0)));
            GameState gs = new GameState(1L, 0L, GameStatus.RUNNING, p.name(), p.version(), Map.of(fa, f), Map.of(sys.id(), sys), Map.of(), Map.of(), Map.of(), Map.of(), Set.of());
            System.out.println("KARD " + bt + " w=" + KardashevCalculator.capturedWatts(gs, fa, p) + " k=" + KardashevCalculator.kValue(gs, fa, p) + " tier=" + KardashevCalculator.tier(gs, fa, p));
        }
        System.out.println("KFROM " + KardashevCalculator.kFromWatts(1e16) + " " + KardashevCalculator.kFromWatts(1e26) + " " + KardashevCalculator.kFromWatts(1e36) + " " + KardashevCalculator.kFromWatts(2e26)+ " " + KardashevCalculator.kFromWatts(1.5000000000001e26));
        System.out.println("PROFILE_CANON_HASH " + StateHasher.sha256Hex(p));
        System.out.println("PROFILE_LARGE_HASH " + StateHasher.sha256Hex(BalanceProfileLoader.parse(Files.readString(Path.of(a[0], "large-persistent.json")))));
        // leniency probes
        tryParse("build-no-slot", "{\"type\":\"Build\",\"planet\":\"p\",\"buildingType\":\"MINE\"}", Action.class);
        tryParse("build-float-slot", "{\"type\":\"Build\",\"planet\":\"p\",\"slot\":1.0,\"buildingType\":\"MINE\"}", Action.class);
        tryParse("build-str-slot", "{\"type\":\"Build\",\"planet\":\"p\",\"slot\":\"1\",\"buildingType\":\"MINE\"}", Action.class);
        tryParse("build-extra", "{\"type\":\"Build\",\"planet\":\"p\",\"slot\":1,\"buildingType\":\"MINE\",\"x\":1}", Action.class);
        tryParse("build-lower-enum", "{\"type\":\"Build\",\"planet\":\"p\",\"slot\":1,\"buildingType\":\"mine\"}", Action.class);
        tryParse("explore-missing", "{\"type\":\"Explore\"}", Action.class);
        tryParse("explore-blank", "{\"type\":\"Explore\",\"targetSystem\":\" \"}", Action.class);
        tryParse("explore-num-id", "{\"type\":\"Explore\",\"targetSystem\":5}", Action.class);
        tryParse("no-type", "{\"targetSystem\":\"x\"}", Action.class);
        tryParse("null-type", "{\"type\":null}", Action.class);
        tryParse("num-type", "{\"type\":5}", Action.class);
        tryParse("unknown", "{\"type\":\"WarpJump\",\"futureField\":42}", Action.class);
        tryParse("unknownaction-name", "{\"type\":\"UnknownAction\"}", Action.class);
        tryParse("type-not-first", "{\"targetSystem\":\"x\",\"type\":\"Explore\"}", Action.class);
        tryParse("hold-extra", "{\"type\":\"Hold\",\"x\":1}", Action.class);
        tryParse("trade-no-expires", "{\"type\":\"ProposeTrade\",\"to\":\"b\",\"give\":{\"energy\":1},\"receive\":{}}", Action.class);
        tryParse("trade-null-expires", "{\"type\":\"ProposeTrade\",\"to\":\"b\",\"give\":{\"energy\":1,\"minerals\":0,\"food\":0,\"tech\":0,\"influence\":0},\"receive\":{},\"expiresIn\":null}", Action.class);
        tryParse("attack-bad-kind", "{\"type\":\"Attack\",\"fleet\":\"f\",\"target\":{\"kind\":\"planet\",\"x\":1}}", Action.class);
        tryParse("attack-ok", "{\"type\":\"Attack\",\"fleet\":\"f\",\"target\":{\"kind\":\"system\",\"system\":\"s\"}}", Action.class);
        tryParse("move-no-path", "{\"type\":\"MoveFleet\",\"fleet\":\"f\",\"destination\":\"s\"}", Action.class);
        tryParse("treaty-no-terms", "{\"type\":\"ProposeTreaty\",\"to\":\"b\",\"treatyType\":\"ALLIANCE\"}", Action.class);
        tryParse("resp-empty", "{}", AgentResponse.class);
        tryParse("resp-null-lists", "{\"messages\":null,\"actions\":null}", AgentResponse.class);
        tryParse("resp-neg", "{\"schemaVersion\":-1}", AgentResponse.class);
        tryParse("msg-extra", "{\"messages\":[{\"to\":\"b\",\"text\":\"x\",\"zz\":1}]}", AgentResponse.class);
        tryParse("fleet-min", "{\"id\":\"f\",\"owner\":\"o\",\"stance\":\"BALANCED\",\"ships\":[]}", Fleet.class);
        tryParse("fleet-noships", "{\"id\":\"f\",\"owner\":\"o\",\"stance\":\"BALANCED\"}", Fleet.class);
        tryParse("faction-min", "{\"id\":\"f\",\"name\":\"n\",\"stockpiles\":{},\"techProgress\":{}}", Faction.class);
        tryParse("faction-notech", "{\"id\":\"f\",\"name\":\"n\",\"stockpiles\":{}}", Faction.class);
        tryParse("system-noowner", "{\"id\":\"s\",\"name\":\"n\",\"coords\":{\"x\":1,\"y\":2},\"planets\":[],\"population\":1,\"loyalty\":0.5}", ActiveSystem.class);
        tryParse("warstate", "{\"a\":\"z\",\"b\":\"a\",\"sinceTick\":3}", WarState.class);
        tryParse("order-directed-key", "{\"id\":\"o\",\"hubSystem\":\"s\",\"faction\":\"f\",\"side\":\"BUY\",\"resource\":\"FOOD\",\"quantity\":1,\"price\":1,\"placedTick\":1,\"expiresTick\":2,\"addressee\":null,\"status\":\"OPEN\",\"directed\":false}", MarketOrder.class);
        tryParse("state-nowars", "{\"gameSeed\":1,\"tick\":0,\"status\":\"RUNNING\",\"balanceProfileName\":\"x\",\"balanceProfileVersion\":1,\"factions\":{},\"systems\":{},\"fleets\":{},\"treaties\":{},\"routes\":{},\"marketOrders\":{}}", GameState.class);
        tryParse("state-nomaps", "{\"gameSeed\":1,\"tick\":0,\"status\":\"RUNNING\",\"balanceProfileName\":\"x\",\"balanceProfileVersion\":1}", GameState.class);
        com.stellarcompact.engine.validation.ValidationFixturesDump.dump();
        com.stellarcompact.engine.resolve.ResolveFixturesDump.dump();
    }
}
