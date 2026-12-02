package com.stellarcompact.engine.validation;

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import com.fasterxml.jackson.databind.json.JsonMapper;
import com.fasterxml.jackson.databind.node.ArrayNode;
import com.fasterxml.jackson.databind.node.ObjectNode;
import com.fasterxml.jackson.datatype.jdk8.Jdk8Module;
import com.stellarcompact.engine.action.Action;
import com.stellarcompact.engine.action.AttackTarget;
import com.stellarcompact.engine.action.BlockadeTarget;
import com.stellarcompact.engine.action.EspionageOperation;
import com.stellarcompact.engine.action.UnknownAction;
import com.stellarcompact.engine.config.BalanceProfile;
import com.stellarcompact.engine.config.BalanceProfileLoader;
import com.stellarcompact.engine.hash.StateHasher;
import com.stellarcompact.engine.map.LaneNetwork;
import com.stellarcompact.engine.state.ActiveSystem;
import com.stellarcompact.engine.state.Building;
import com.stellarcompact.engine.state.BuildingStatus;
import com.stellarcompact.engine.state.BuildingType;
import com.stellarcompact.engine.state.Faction;
import com.stellarcompact.engine.state.FactionId;
import com.stellarcompact.engine.state.Fleet;
import com.stellarcompact.engine.state.FleetId;
import com.stellarcompact.engine.state.FleetStance;
import com.stellarcompact.engine.state.GameState;
import com.stellarcompact.engine.state.GameStatus;
import com.stellarcompact.engine.state.MarketOrder;
import com.stellarcompact.engine.state.MarketOrderId;
import com.stellarcompact.engine.state.MarketSide;
import com.stellarcompact.engine.state.OrderStatus;
import com.stellarcompact.engine.state.PhysicalResource;
import com.stellarcompact.engine.state.PlanetId;
import com.stellarcompact.engine.state.ResourceBundle;
import com.stellarcompact.engine.state.Route;
import com.stellarcompact.engine.state.RouteId;
import com.stellarcompact.engine.state.RouteKind;
import com.stellarcompact.engine.state.Ship;
import com.stellarcompact.engine.state.SystemId;
import com.stellarcompact.engine.state.TechId;
import com.stellarcompact.engine.state.TechProgress;
import com.stellarcompact.engine.state.TechStatus;
import com.stellarcompact.engine.state.Treaty;
import com.stellarcompact.engine.state.TreatyId;
import com.stellarcompact.engine.state.TreatyStatus;
import com.stellarcompact.engine.state.TreatyType;
import com.stellarcompact.engine.state.WarState;

import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.Set;

import static com.stellarcompact.engine.validation.Fixtures.ALPHA;
import static com.stellarcompact.engine.validation.Fixtures.BETA;
import static com.stellarcompact.engine.validation.Fixtures.FLEET_A;
import static com.stellarcompact.engine.validation.Fixtures.FLEET_B;
import static com.stellarcompact.engine.validation.Fixtures.OFFER_1;
import static com.stellarcompact.engine.validation.Fixtures.PLANET_A;
import static com.stellarcompact.engine.validation.Fixtures.PLANET_B;
import static com.stellarcompact.engine.validation.Fixtures.ROUTE_B;
import static com.stellarcompact.engine.validation.Fixtures.SYS_A;
import static com.stellarcompact.engine.validation.Fixtures.SYS_B;
import static com.stellarcompact.engine.validation.Fixtures.SYS_NEUTRAL;
import static com.stellarcompact.engine.validation.Fixtures.TECH_DRIVE;
import static com.stellarcompact.engine.validation.Fixtures.TREATY_1;

/**
 * Records what the ORIGINAL Java {@link ActionValidator} decides over a broad
 * matrix of (state, actor, balance profile, lane network, action), as
 * {@code validator_reference.tsv}. The Rust port must reproduce every verdict
 * (reason code, message, treaty id) exactly. Lives in the validator's package
 * because its test fixtures are package-private. Regenerate with
 * regen_java_reference.sh.
 *
 * <p>Tab-separated records (tabs never occur inside a field: free text is JSON):
 * <pre>
 * PROFILE key sha256                 canonical hash of a balance profile
 * NET     key a|b|ticks,...          lanes in insertion order ("-" = no lanes)
 * STATE   key sha256 json            a game state and its canonical hash
 * ACTION  id json                    an action in wire form
 * CASE    state actor profile net action V
 * CASE    state actor profile net action R code treatyId|- "message"
 * </pre>
 * Net {@code none} means the validator overload that takes no network.
 *
 * <p>The matrix never builds a situation whose Java outcome depends on the
 * iteration order of an unordered map (two treaties forbidding the same
 * hostility, two techs gating the same capability, one planet id in two
 * systems), so the file is reproducible.
 */
public final class ValidatorReferenceDump {

    private static final ObjectMapper M = JsonMapper.builder().addModule(new Jdk8Module()).build();

    private static final FactionId GAMMA = new FactionId("gamma");
    private static final FactionId GHOST = new FactionId("ghost");
    private static final SystemId SYS_C = new SystemId("sysC");
    private static final SystemId SYS_D = new SystemId("sysD");
    private static final SystemId SYS_GHOST = new SystemId("ghostSys");
    private static final PlanetId PLANET_N = new PlanetId("planetN");
    private static final PlanetId PLANET_C = new PlanetId("planetC");
    private static final PlanetId PLANET_D = new PlanetId("planetD");
    private static final PlanetId PLANET_D2 = new PlanetId("planetD2");
    private static final PlanetId PLANET_GHOST = new PlanetId("ghostPlanet");
    private static final FleetId FLEET_A2 = new FleetId("fleetA2");
    private static final FleetId FLEET_A3 = new FleetId("fleetA3");
    private static final FleetId FLEET_B2 = new FleetId("fleetB2");
    private static final FleetId FLEET_C = new FleetId("fleetC");
    private static final FleetId FLEET_GHOST = new FleetId("ghostFleet");
    private static final RouteId ROUTE_A = new RouteId("routeA");
    private static final RouteId ROUTE_C = new RouteId("routeC");
    private static final RouteId ROUTE_GHOST = new RouteId("ghostRoute");

    /** Action-type scopes (simple class names of the Action records). */
    private static final Set<String> ALL = Set.of();
    private static final Set<String> MOVEMENT = Set.of("Explore", "Colonize", "MoveFleet");
    private static final Set<String> ECONOMY = Set.of("Build", "Research", "BuildFleet", "Terraform");
    private static final Set<String> SPENDING =
            Set.of("Build", "Research", "ProposeTrade", "Tribute", "DemandTribute");
    private static final Set<String> TRADES = Set.of("AcceptTrade", "DeclineTrade", "WithdrawTrade");
    private static final Set<String> HOSTILE = Set.of("DeclareWar", "Attack", "Blockade", "Raid",
            "AcceptTreaty", "DeclineTreaty", "BreakTreaty", "Espionage");
    private static final Set<String> UNKNOWN_ACTOR = Set.of("Hold", "UnknownAction", "Explore");

    /** One slice of the matrix: these actors x profiles x nets x the scoped actions. */
    private record Slice(String state, List<FactionId> actors, List<String> profiles,
                         List<String> nets, Set<String> scope, boolean bigIds) {
    }

    private static final Map<String, GameState> STATES = new LinkedHashMap<>();
    private static final Map<String, BalanceProfile> PROFILES = new LinkedHashMap<>();
    private static final Map<String, LaneNetwork> NETS = new LinkedHashMap<>();
    private static final Map<String, String> NET_SPECS = new LinkedHashMap<>();
    /** Actions that only name ids of the base fixture world (plus unknown ids). */
    private static final List<Action> COMMON = new ArrayList<>();
    /** Actions that name ids existing only in the big world. */
    private static final List<Action> BIG_ONLY = new ArrayList<>();
    private static final List<Slice> SLICES = new ArrayList<>();

    private ValidatorReferenceDump() {
    }

    // ===== profiles ===========================================================

    /** The fixture profile with a real tech tree and multi-resource costs. */
    private static BalanceProfile gateProfile() {
        Map<String, Double> costs = new LinkedHashMap<>();
        costs.put("warpDrive", 100.0);
        costs.put("hyper", 2500.5);
        costs.put("cheap", 0.0);
        costs.put("tiny", 1.0E-4);
        costs.put("huge", 1.5e26);
        costs.put("multi", 1.0);
        costs.put("selfloop", 7.0);
        Map<String, List<String>> prereqs = new LinkedHashMap<>();
        prereqs.put("hyper", List.of("warpDrive", "cheap"));
        prereqs.put("orphan", List.of("warpDrive"));
        prereqs.put("cheap", List.of());
        prereqs.put("selfloop", List.of("selfloop"));
        prereqs.put("multi", List.of("tiny", "warpDrive", "cheap"));
        Map<String, List<String>> unlocks = new LinkedHashMap<>();
        unlocks.put("warpDrive", List.of("mine", "cruiser"));
        unlocks.put("hyper", List.of("shipyard", "farm", "scout"));
        unlocks.put("cheap", List.of());
        Map<String, BalanceProfile.ResourceBundle> build = new LinkedHashMap<>();
        build.put("mine", new BalanceProfile.ResourceBundle(0, 50, 0, 0, 0));
        build.put("solarArray", new BalanceProfile.ResourceBundle(10.5, 20, 0.001, 1.0E7, 3));
        build.put("farm", new BalanceProfile.ResourceBundle(1, 1, 1, 1, 1));
        build.put("researchLab", new BalanceProfile.ResourceBundle(0, 0, 0, 0, 0));
        build.put("monument", new BalanceProfile.ResourceBundle(0, 0, 0, 0, 1000.5));
        return new BalanceProfile(
                "small-default", 1,
                new BalanceProfile.Resources(Map.of(), Map.of(), 0.1),
                new BalanceProfile.Population(1.0, 0.5, 0.1, 5, Map.of()),
                new BalanceProfile.Market("priceTimePriority", 0.5, "ENERGY"),
                new BalanceProfile.Construction(Map.of("mine", 3), build, Map.of("toxic", "arid")),
                new BalanceProfile.Combat(Map.of("scout", 1.0), List.of(0.8, 1.2), 0.2, 0.3, 0.1),
                new BalanceProfile.Movement(0.5, true),
                new BalanceProfile.Tech(costs, Map.of("warpDrive", 5), Map.of("warpDrive", 1.5),
                        prereqs, unlocks),
                new BalanceProfile.Diplomacy(
                        new BalanceProfile.Reputation(1.0, 1.0, 1.0, 1.0), Map.of()),
                new BalanceProfile.Victory(
                        new BalanceProfile.Domination(0.6),
                        new BalanceProfile.Economic(1000, 50),
                        new BalanceProfile.Diplomatic(0.6),
                        new BalanceProfile.Survival(1000),
                        new BalanceProfile.Wonder(3, 50),
                        new BalanceProfile.ScoreWeights(1, 1, 1, 1, 1, 1, 1)),
                new BalanceProfile.Tick(1000, 2, 5000));
    }

    // ===== networks ===========================================================

    private static void net(String key, Object... lanes) {
        LaneNetwork.Builder b = LaneNetwork.builder();
        StringBuilder spec = new StringBuilder();
        for (int i = 0; i < lanes.length; i += 3) {
            SystemId from = (SystemId) lanes[i];
            SystemId to = (SystemId) lanes[i + 1];
            int ticks = (Integer) lanes[i + 2];
            b.addLane(from, to, ticks);
            if (spec.length() > 0) {
                spec.append(',');
            }
            spec.append(from.value()).append('|').append(to.value()).append('|').append(ticks);
        }
        NETS.put(key, b.build());
        NET_SPECS.put(key, spec.length() == 0 ? "-" : spec.toString());
    }

    // ===== states =============================================================

    private static Map<TechId, TechProgress> tech(TechStatus status, String... keys) {
        Map<TechId, TechProgress> m = new LinkedHashMap<>();
        for (String key : keys) {
            TechId id = new TechId(key);
            m.put(id, new TechProgress(id, status, 0));
        }
        return m;
    }

    private static GameState withBuildings(Building... buildings) {
        return Fixtures.baseState(Map.of(), Fixtures.rich(), Map.of(), List.of(buildings));
    }

    private static GameState withTreaty(Treaty treaty) {
        return Fixtures.baseState(Map.of(treaty.id(), treaty), Fixtures.rich(), Map.of(), List.of());
    }

    private static Treaty treaty(String id, TreatyType type, TreatyStatus status,
                                 FactionId... parties) {
        return new Treaty(new TreatyId(id), type, List.of(parties), Map.of(), 0L, 100L, status);
    }

    private static MarketOrder order(String id, FactionId owner, Optional<FactionId> addressee,
                                     long expiresTick, OrderStatus status) {
        return new MarketOrder(new MarketOrderId(id), SYS_A, owner, MarketSide.SELL,
                PhysicalResource.MINERALS, 10.0, 1.0, 0L, expiresTick, addressee, status);
    }

    private static Fleet travelling(FleetId id, FactionId owner, Optional<SystemId> from,
                                    List<SystemId> path, int eta) {
        return new Fleet(id, owner, from, Optional.of(path), FleetStance.AGGRESSIVE,
                List.of(new Ship("scout", 2)), Optional.of(eta));
    }

    /** Three factions, five systems, travelling fleets, a full treaty ledger, two wars. */
    private static GameState bigState() {
        Map<TechId, TechProgress> alphaTech = new LinkedHashMap<>();
        alphaTech.put(TECH_DRIVE, new TechProgress(TECH_DRIVE, TechStatus.UNLOCKED, 0));
        TechId cruiser = new TechId("cruiserDoctrine");
        alphaTech.put(cruiser, new TechProgress(cruiser, TechStatus.RESEARCHING, 2));
        Faction alpha = Fixtures.faction(ALPHA, new ResourceBundle(500, 40, 0, 120.5, 3), alphaTech)
                .withExplored(SYS_NEUTRAL).withExplored(SYS_D);
        Faction beta = Fixtures.faction(BETA, Fixtures.rich(), Map.of()).withExplored(SYS_A);
        Faction gamma = Fixtures.faction(GAMMA, new ResourceBundle(5, 5, 5, 5, 5), Map.of());

        ActiveSystem sysA = Fixtures.ownedSystem(SYS_A, ALPHA, List.of(
                Fixtures.planetWithSlots(PLANET_A, 3, List.of(Fixtures.activeBuilding(0, BuildingType.MINE)))));
        ActiveSystem sysB = Fixtures.ownedSystem(SYS_B, BETA, List.of(
                Fixtures.planetWithSlots(PLANET_B, 3, List.of(Fixtures.activeBuilding(2, BuildingType.SHIPYARD)))));
        ActiveSystem sysN = Fixtures.neutralSystem(SYS_NEUTRAL, List.of(
                Fixtures.planetWithSlots(PLANET_N, 2, List.of())));
        ActiveSystem sysC = Fixtures.ownedSystem(SYS_C, GAMMA, List.of(
                Fixtures.planetWithSlots(PLANET_C, 1, List.of())));
        ActiveSystem sysD = Fixtures.ownedSystem(SYS_D, ALPHA, List.of(
                Fixtures.planetWithSlots(PLANET_D, 4, List.of(
                        Fixtures.activeBuilding(0, BuildingType.SHIPYARD),
                        Fixtures.activeBuilding(1, BuildingType.TERRAFORMER),
                        new Building(3, BuildingType.FARM, BuildingStatus.UNDER_CONSTRUCTION, 1))),
                Fixtures.planetWithSlots(PLANET_D2, 0, List.of())));

        Map<SystemId, ActiveSystem> systems = new LinkedHashMap<>();
        for (ActiveSystem s : List.of(sysA, sysB, sysN, sysC, sysD)) {
            systems.put(s.id(), s);
        }
        Map<FleetId, Fleet> fleets = new LinkedHashMap<>();
        for (Fleet f : List.of(
                Fixtures.fleetAt(FLEET_A, ALPHA, SYS_A),
                travelling(FLEET_A2, ALPHA, Optional.of(SYS_A), List.of(SYS_NEUTRAL), 2),
                travelling(FLEET_A3, ALPHA, Optional.empty(), List.of(SYS_B), 1),
                Fixtures.fleetAt(FLEET_B, BETA, SYS_B),
                Fixtures.fleetAt(FLEET_B2, BETA, SYS_NEUTRAL),
                Fixtures.fleetAt(FLEET_C, GAMMA, SYS_NEUTRAL))) {
            fleets.put(f.id(), f);
        }
        Map<TreatyId, Treaty> treaties = new LinkedHashMap<>();
        for (Treaty t : List.of(
                treaty("treaty1", TreatyType.NON_AGGRESSION, TreatyStatus.ACTIVE, ALPHA, GAMMA),
                treaty("treaty2", TreatyType.TRADE_PACT, TreatyStatus.ACTIVE, BETA, ALPHA),
                treaty("treaty3", TreatyType.ALLIANCE, TreatyStatus.PROPOSED, BETA, GAMMA),
                treaty("treaty4", TreatyType.DEFENSIVE_PACT, TreatyStatus.PROPOSED, GAMMA, ALPHA),
                treaty("treaty5", TreatyType.CEASEFIRE, TreatyStatus.EXPIRED, ALPHA, BETA))) {
            treaties.put(t.id(), t);
        }
        Map<RouteId, Route> routes = new LinkedHashMap<>();
        for (Route r : List.of(
                Fixtures.routeOwnedBy(ROUTE_B, BETA, SYS_B, SYS_NEUTRAL),
                Fixtures.routeOwnedBy(ROUTE_A, ALPHA, SYS_A, SYS_D),
                Fixtures.routeOwnedBy(ROUTE_C, GAMMA, SYS_C, SYS_NEUTRAL))) {
            routes.put(r.id(), r);
        }
        Map<MarketOrderId, MarketOrder> orders = new LinkedHashMap<>();
        for (MarketOrder o : List.of(
                order("offer1", BETA, Optional.of(ALPHA), 1000L, OrderStatus.OPEN),
                order("offer2", ALPHA, Optional.of(BETA), 1000L, OrderStatus.OPEN),
                order("offer3", GAMMA, Optional.of(ALPHA), 3L, OrderStatus.OPEN),
                order("offer4", BETA, Optional.empty(), 1000L, OrderStatus.PARTIALLY_FILLED),
                order("offer5", GAMMA, Optional.of(BETA), 5L, OrderStatus.OPEN))) {
            orders.put(o.id(), o);
        }
        Map<FactionId, Faction> factions = new LinkedHashMap<>();
        factions.put(ALPHA, alpha);
        factions.put(BETA, beta);
        factions.put(GAMMA, gamma);
        return new GameState(7L, 5L, GameStatus.RUNNING, "small-default", 1,
                factions, systems, fleets, treaties, routes, orders,
                Set.of(new WarState(ALPHA, BETA, 2L), new WarState(GAMMA, BETA, 4L)));
    }

    private static void defineStates() {
        GameState base = Fixtures.baseState();
        STATES.put("base", base);
        STATES.put("war_ab", Fixtures.baseStateAtWar(ALPHA, BETA));
        STATES.put("custom", Fixtures.baseState(
                Map.of(TREATY_1, Fixtures.activeTreaty(TreatyType.NON_AGGRESSION, ALPHA, BETA)),
                new ResourceBundle(1, 2, 3, 4, 5),
                Map.of(TECH_DRIVE, new TechProgress(TECH_DRIVE, TechStatus.UNLOCKED, 0)),
                List.of(Fixtures.activeBuilding(0, BuildingType.MINE))));
        STATES.put("big", bigState());

        STATES.put("explored_n", Fixtures.baseStateWithExplored(SYS_NEUTRAL));
        STATES.put("explored_b", Fixtures.baseStateWithExplored(SYS_B));

        STATES.put("stock_zero",
                Fixtures.baseState(Map.of(), ResourceBundle.ZERO, Map.of(), List.of()));
        STATES.put("stock_exact",
                Fixtures.baseState(Map.of(), new ResourceBundle(10, 50, 0, 100, 5), Map.of(), List.of()));
        STATES.put("stock_under", Fixtures.baseState(Map.of(),
                new ResourceBundle(9.999, 49.999, 0, 99.999, 4.999), Map.of(), List.of()));
        STATES.put("stock_debt", Fixtures.baseState(Map.of(),
                new ResourceBundle(-1, 1e9, -0.5, 1e30, 0), Map.of(), List.of()));

        for (TreatyType type : TreatyType.values()) {
            STATES.put("treaty_" + type.name().toLowerCase() + "_active",
                    withTreaty(Fixtures.activeTreaty(type, ALPHA, BETA)));
        }
        for (TreatyStatus status : TreatyStatus.values()) {
            STATES.put("treaty_alliance_" + status.name().toLowerCase(),
                    withTreaty(treaty("treaty1", TreatyType.ALLIANCE, status, BETA, ALPHA)));
        }
        STATES.put("treaty_outsiders", withTreaty(
                treaty("treaty1", TreatyType.ALLIANCE, TreatyStatus.PROPOSED, BETA, GAMMA)));
        STATES.put("treaty_outsiders_active", withTreaty(
                treaty("treaty1", TreatyType.NON_AGGRESSION, TreatyStatus.ACTIVE, BETA, GAMMA)));
        STATES.put("treaty_ceasefire_at_war",
                withTreaty(Fixtures.activeTreaty(TreatyType.CEASEFIRE, ALPHA, BETA)).withWar(BETA, ALPHA, 3L));
        STATES.put("treaty_tradepact_at_war",
                withTreaty(Fixtures.activeTreaty(TreatyType.TRADE_PACT, ALPHA, BETA)).withWar(ALPHA, BETA, 3L));

        STATES.put("offer_to_beta", Fixtures.baseStateWithOffer(Fixtures.offer(OFFER_1, BETA, BETA, 1000L)));
        STATES.put("offer_expired", Fixtures.baseStateWithOffer(Fixtures.offer(OFFER_1, BETA, ALPHA, 4L)));
        STATES.put("offer_last_tick", Fixtures.baseStateWithOffer(Fixtures.offer(OFFER_1, BETA, ALPHA, 5L)));
        STATES.put("offer_open_book", Fixtures.baseStateWithOffer(
                order("offer1", BETA, Optional.empty(), 1000L, OrderStatus.OPEN)));
        STATES.put("offer_own", Fixtures.baseStateWithOffer(Fixtures.offer(OFFER_1, ALPHA, BETA, 4L)));
        STATES.put("offer_self_addressed", Fixtures.baseStateWithOffer(Fixtures.offer(OFFER_1, ALPHA, ALPHA, 1000L)));
        for (OrderStatus status : OrderStatus.values()) {
            STATES.put("offer_" + status.name().toLowerCase(), Fixtures.baseStateWithOffer(
                    order("offer1", BETA, Optional.of(ALPHA), 1000L, status)));
        }
        STATES.put("offer_none", base.withMarketOrders(Map.of()));
        STATES.put("tick_1000", base.withTick(1000L));
        STATES.put("tick_1001", base.withTick(1001L));
        STATES.put("tick_0", base.withTick(0L));

        for (BuildingStatus status : BuildingStatus.values()) {
            String s = status.name().toLowerCase();
            STATES.put("terraformer_" + s, withBuildings(new Building(0, BuildingType.TERRAFORMER, status, 0)));
            STATES.put("shipyard_" + s, withBuildings(new Building(2, BuildingType.SHIPYARD, status, 0)));
        }
        STATES.put("slot1_farm", withBuildings(Fixtures.activeBuilding(1, BuildingType.FARM)));
        STATES.put("slots_full", withBuildings(
                Fixtures.activeBuilding(0, BuildingType.SHIPYARD),
                new Building(1, BuildingType.TERRAFORMER, BuildingStatus.UNDER_CONSTRUCTION, 2),
                Fixtures.activeBuilding(2, BuildingType.TERRAFORMER)));

        for (TechStatus status : TechStatus.values()) {
            STATES.put("drive_" + status.name().toLowerCase(), Fixtures.baseState(Map.of(),
                    Fixtures.rich(), tech(status, "warpDrive"),
                    List.of(Fixtures.activeBuilding(0, BuildingType.SHIPYARD))));
        }
        STATES.put("tech_corvette", Fixtures.baseState(Map.of(), Fixtures.rich(),
                tech(TechStatus.UNLOCKED, "corvetteDoctrine"),
                List.of(Fixtures.activeBuilding(0, BuildingType.SHIPYARD))));
        STATES.put("tech_cruiser_market", Fixtures.baseState(Map.of(), Fixtures.rich(),
                tech(TechStatus.UNLOCKED, "cruiserDoctrine", "marketNetworks"),
                List.of(Fixtures.activeBuilding(0, BuildingType.SHIPYARD))));
        BalanceProfile small = PROFILES.get("small");
        STATES.put("tech_small_all", Fixtures.baseState(Map.of(),
                new ResourceBundle(1e12, 1e12, 1e12, 1e12, 1e12),
                tech(TechStatus.UNLOCKED, small.tech().costs().keySet().stream().sorted().toArray(String[]::new)),
                List.of(Fixtures.activeBuilding(0, BuildingType.SHIPYARD))));
        STATES.put("tech_small_researching", Fixtures.baseState(Map.of(), Fixtures.rich(),
                tech(TechStatus.RESEARCHING, small.tech().costs().keySet().stream().sorted().toArray(String[]::new)),
                List.of(Fixtures.activeBuilding(0, BuildingType.SHIPYARD))));
        Map<TechId, TechProgress> mix = new LinkedHashMap<>();
        mix.putAll(tech(TechStatus.UNLOCKED, "warpDrive", "tiny"));
        mix.putAll(tech(TechStatus.RESEARCHING, "orphan", "hyper"));
        mix.putAll(tech(TechStatus.LOCKED, "cheap", "unlisted"));
        STATES.put("tech_gate_mix", Fixtures.baseState(Map.of(),
                new ResourceBundle(1000, 1000, 1000, 2500.5, 1000.5), mix,
                List.of(Fixtures.activeBuilding(0, BuildingType.SHIPYARD))));
        STATES.put("tech_gate_all", Fixtures.baseState(Map.of(),
                new ResourceBundle(1000, 1000, 1000, 1e27, 1000),
                tech(TechStatus.UNLOCKED, "warpDrive", "tiny", "cheap", "hyper"),
                List.of(Fixtures.activeBuilding(0, BuildingType.SHIPYARD))));

        STATES.put("fleet_in_transit", base.withFleet(
                travelling(FLEET_A, ALPHA, Optional.of(SYS_A), List.of(SYS_NEUTRAL), 2)));
        STATES.put("fleet_in_deep_space", base.withFleet(
                travelling(FLEET_A, ALPHA, Optional.empty(), List.of(SYS_NEUTRAL, SYS_B), 1)));
        STATES.put("fleet_arriving", base.withFleet(
                travelling(FLEET_A, ALPHA, Optional.of(SYS_NEUTRAL), List.of(SYS_B), 0)));
        STATES.put("fleet_at_neutral", base.withFleet(Fixtures.fleetAt(FLEET_A, ALPHA, SYS_NEUTRAL)));
        STATES.put("fleet_at_enemy", base.withFleet(Fixtures.fleetAt(FLEET_A, ALPHA, SYS_B)));
        STATES.put("fleet_nowhere", base.withFleet(new Fleet(FLEET_A, ALPHA, Optional.empty(),
                Optional.empty(), FleetStance.DEFENSIVE, List.of())));
    }

    // ===== actions ============================================================

    private static ResourceBundle rb(double e, double m, double f, double t, double i) {
        return new ResourceBundle(e, m, f, t, i);
    }

    private static void defineActions() {
        List<Action> c = COMMON;
        List<Action> b = BIG_ONLY;
        List<FactionId> factions = List.of(ALPHA, BETA, GHOST);
        SystemId weird = new SystemId("sys \"q\" é世🚀");

        c.add(new Action.Hold());
        c.add(new UnknownAction("FutureMove"));
        c.add(new UnknownAction("  "));
        c.add(new UnknownAction("Warp 'Jump' é"));

        for (SystemId s : List.of(SYS_A, SYS_B, SYS_NEUTRAL, SYS_GHOST, weird)) {
            c.add(new Action.Explore(s));
        }
        for (SystemId s : List.of(SYS_C, SYS_D)) {
            b.add(new Action.Explore(s));
        }

        for (PlanetId p : List.of(PLANET_A, PLANET_B, PLANET_GHOST)) {
            for (FleetId f : List.of(FLEET_A, FLEET_B, FLEET_GHOST)) {
                c.add(new Action.Colonize(p, f));
            }
        }
        for (PlanetId p : List.of(PLANET_N, PLANET_C, PLANET_D, PLANET_D2)) {
            for (FleetId f : List.of(FLEET_A, FLEET_A2, FLEET_A3, FLEET_B2, FLEET_C)) {
                b.add(new Action.Colonize(p, f));
            }
        }
        b.add(new Action.Colonize(PLANET_A, FLEET_A2));
        b.add(new Action.Colonize(PLANET_A, FLEET_A3));

        for (int slot : new int[]{0, 1, 2, 3, 9, Integer.MAX_VALUE}) {
            c.add(new Action.Build(PLANET_A, slot, BuildingType.MINE));
        }
        for (BuildingType type : BuildingType.values()) {
            if (type != BuildingType.MINE) {
                c.add(new Action.Build(PLANET_A, 0, type));
            }
        }
        c.add(new Action.Build(PLANET_A, 1, BuildingType.SOLAR_ARRAY));
        c.add(new Action.Build(PLANET_A, 2, BuildingType.MARKET_HUB));
        c.add(new Action.Build(PLANET_B, 0, BuildingType.MINE));
        c.add(new Action.Build(PLANET_B, 9, BuildingType.MARKET_HUB));
        c.add(new Action.Build(PLANET_GHOST, 0, BuildingType.MINE));
        for (PlanetId p : List.of(PLANET_N, PLANET_C, PLANET_D, PLANET_D2)) {
            for (int slot : new int[]{0, 1, 2, 3, 4}) {
                b.add(new Action.Build(p, slot, BuildingType.MINE));
            }
            b.add(new Action.Build(p, 2, BuildingType.SOLAR_ARRAY));
        }

        List<String> techs = new ArrayList<>(List.of("warpDrive", "phlogiston", "hyper", "cheap",
                "tiny", "huge", "multi", "selfloop", "orphan", "unlisted", "mine"));
        techs.addAll(PROFILES.get("small").tech().costs().keySet().stream().sorted().toList());
        for (String t : techs) {
            c.add(new Action.Research(new TechId(t)));
        }

        for (PlanetId p : List.of(PLANET_A, PLANET_B, PLANET_GHOST)) {
            c.add(new Action.Terraform(p));
        }
        for (PlanetId p : List.of(PLANET_N, PLANET_C, PLANET_D, PLANET_D2)) {
            b.add(new Action.Terraform(p));
        }

        for (String spec : List.of("cruiser", "corvette", "capital", "freighter", "scout", "mine",
                "Cruiser", "marketHub")) {
            c.add(new Action.BuildFleet(SYS_A, spec));
        }
        for (SystemId s : List.of(SYS_B, SYS_NEUTRAL, SYS_GHOST)) {
            c.add(new Action.BuildFleet(s, "cruiser"));
        }
        for (SystemId s : List.of(SYS_C, SYS_D)) {
            b.add(new Action.BuildFleet(s, "cruiser"));
            b.add(new Action.BuildFleet(s, "freighter"));
        }

        List<List<SystemId>> walks = List.of(
                List.of(SYS_NEUTRAL), List.of(SYS_NEUTRAL, SYS_B), List.of(SYS_B), List.of(SYS_A),
                List.of(SYS_NEUTRAL, SYS_A), List.of(SYS_NEUTRAL, SYS_B, SYS_NEUTRAL),
                List.of(SYS_NEUTRAL, SYS_NEUTRAL), List.of(SYS_GHOST),
                List.of(SYS_GHOST, SYS_NEUTRAL), List.of(SYS_NEUTRAL, SYS_GHOST, SYS_B),
                List.of(SYS_B, SYS_NEUTRAL, SYS_A));
        for (FleetId f : List.of(FLEET_A, FLEET_B, FLEET_GHOST)) {
            for (List<SystemId> walk : walks) {
                c.add(new Action.MoveFleet(f, walk, walk.get(walk.size() - 1)));
            }
            c.add(new Action.MoveFleet(f, List.of(), SYS_NEUTRAL));
            c.add(new Action.MoveFleet(f, List.of(), SYS_GHOST));
            c.add(new Action.MoveFleet(f, List.of(SYS_B), SYS_NEUTRAL));
            c.add(new Action.MoveFleet(f, List.of(SYS_NEUTRAL, SYS_B), SYS_NEUTRAL));
            c.add(new Action.MoveFleet(f, List.of(SYS_NEUTRAL), SYS_GHOST));
        }
        List<List<SystemId>> bigWalks = List.of(
                List.of(SYS_NEUTRAL), List.of(SYS_B), List.of(SYS_D), List.of(SYS_C),
                List.of(SYS_NEUTRAL, SYS_C), List.of(SYS_NEUTRAL, SYS_C, SYS_D),
                List.of(SYS_D, SYS_C, SYS_NEUTRAL, SYS_A), List.of(SYS_NEUTRAL, SYS_GHOST));
        for (FleetId f : List.of(FLEET_A, FLEET_A2, FLEET_A3, FLEET_B2, FLEET_C)) {
            for (List<SystemId> walk : bigWalks) {
                b.add(new Action.MoveFleet(f, walk, walk.get(walk.size() - 1)));
            }
            b.add(new Action.MoveFleet(f, List.of(), SYS_C));
        }

        List<PhysicalResource> haul = List.of(PhysicalResource.MINERALS);
        SystemId[][] pairs = {{SYS_A, SYS_NEUTRAL}, {SYS_NEUTRAL, SYS_A}, {SYS_A, SYS_A},
                {SYS_GHOST, SYS_GHOST}, {SYS_A, SYS_GHOST}, {SYS_GHOST, SYS_A},
                {SYS_GHOST, new SystemId("ghostSys2")}, {SYS_B, SYS_NEUTRAL}, {SYS_B, SYS_A},
                {SYS_NEUTRAL, SYS_NEUTRAL}, {SYS_B, SYS_GHOST}};
        for (SystemId[] pair : pairs) {
            c.add(new Action.EstablishRoute(pair[0], pair[1], RouteKind.COMMERCIAL, haul, 5.0));
        }
        c.add(new Action.EstablishRoute(SYS_A, SYS_B, RouteKind.ALLIED, List.of(), 0.0));
        b.add(new Action.EstablishRoute(SYS_C, SYS_D, RouteKind.COMMERCIAL, haul, 5.0));
        b.add(new Action.EstablishRoute(SYS_C, SYS_NEUTRAL, RouteKind.ALLIED, haul, 5.0));
        b.add(new Action.EstablishRoute(SYS_D, SYS_GHOST, RouteKind.COMMERCIAL, haul, 5.0));

        String rocket = "🚀";
        List<String> texts = List.of("greetings", "", "x".repeat(4000), "x".repeat(4001),
                "x".repeat(5000), "é".repeat(4000), "é".repeat(4001),
                rocket.repeat(2000), rocket.repeat(2000) + "x", rocket.repeat(2001),
                "世".repeat(3999) + rocket);
        for (String text : texts) {
            c.add(new Action.SendMessage(BETA, text));
        }
        c.add(new Action.SendMessage(ALPHA, "hi me"));
        c.add(new Action.SendMessage(ALPHA, "x".repeat(4001)));
        c.add(new Action.SendMessage(GHOST, "hi"));
        c.add(new Action.SendMessage(GHOST, "x".repeat(4001)));
        b.add(new Action.SendMessage(GAMMA, "hi"));

        List<ResourceBundle> bundles = List.of(
                rb(10, 0, 0, 0, 0), ResourceBundle.ZERO, rb(0, 50, 0, 0, 0), rb(1000, 1000, 1000, 1000, 1000),
                rb(1000.5, 0, 0, 0, 0), rb(0, 0, 0, 0, 5), rb(0, 0, 0, 0, 5.001), rb(0, 0, 0, 100, 0),
                rb(1.5, 2.25, 0.001, 1.0E7, 123456789.125), rb(1.0E-4, 0, 0, 0, 0), rb(0, 0, 1e21, 0, 0),
                rb(-5, 0, 0, 0, 0), rb(0, -0.0, 0, 0, 0), rb(-1, 0, 0, 0, 2000), rb(0.1 + 0.2, 0, 0, 0, 0));
        for (FactionId to : factions) {
            c.add(new Action.ProposeTrade(to, rb(10, 0, 0, 0, 0), rb(0, 10, 0, 0, 0), Optional.empty()));
            c.add(new Action.ProposeTrade(to, ResourceBundle.ZERO, ResourceBundle.ZERO, Optional.of(3)));
            c.add(new Action.ProposeTrade(to, rb(2000, 0, 0, 0, 0), ResourceBundle.ZERO, Optional.empty()));
            c.add(new Action.Tribute(to, rb(5, 0, 0, 0, 0)));
            c.add(new Action.Tribute(to, ResourceBundle.ZERO));
            c.add(new Action.Tribute(to, rb(0, 0, 0, 0, 5000)));
            c.add(new Action.DemandTribute(to, rb(5, 0, 0, 0, 0), Optional.empty()));
            c.add(new Action.DemandTribute(to, ResourceBundle.ZERO, Optional.of("or war")));
            c.add(new Action.DemandTribute(to, rb(1e30, 0, 0, 0, 0), Optional.of("or else")));
        }
        for (ResourceBundle bundle : bundles) {
            c.add(new Action.ProposeTrade(BETA, bundle, ResourceBundle.ZERO, Optional.empty()));
            c.add(new Action.ProposeTrade(BETA, ResourceBundle.ZERO, bundle, Optional.of(1)));
            c.add(new Action.Tribute(BETA, bundle));
            c.add(new Action.DemandTribute(BETA, bundle, Optional.empty()));
        }
        b.add(new Action.ProposeTrade(GAMMA, rb(500, 40, 0, 120.5, 3), ResourceBundle.ZERO, Optional.empty()));
        b.add(new Action.ProposeTrade(GAMMA, rb(500, 40.5, 0, 0, 0), ResourceBundle.ZERO, Optional.empty()));
        b.add(new Action.Tribute(GAMMA, rb(0, 0, 0.5, 0, 0)));
        b.add(new Action.Tribute(GAMMA, rb(5, 5, 0, 5, 3)));
        b.add(new Action.DemandTribute(GAMMA, rb(5, 0, 0, 0, 0), Optional.empty()));

        for (String id : List.of("offer1", "ghostOffer")) {
            MarketOrderId offer = new MarketOrderId(id);
            c.add(new Action.AcceptTrade(offer));
            c.add(new Action.DeclineTrade(offer));
            c.add(new Action.WithdrawTrade(offer));
        }
        for (String id : List.of("offer2", "offer3", "offer4", "offer5")) {
            MarketOrderId offer = new MarketOrderId(id);
            b.add(new Action.AcceptTrade(offer));
            b.add(new Action.DeclineTrade(offer));
            b.add(new Action.WithdrawTrade(offer));
        }

        for (FactionId to : factions) {
            c.add(new Action.ProposeTreaty(to, TreatyType.TRADE_PACT, Map.of(), Optional.empty()));
        }
        c.add(new Action.ProposeTreaty(BETA, TreatyType.ALLIANCE, Map.of("clause", "no-raid"), Optional.of(50)));
        b.add(new Action.ProposeTreaty(GAMMA, TreatyType.VASSALAGE, Map.of(), Optional.empty()));
        for (String id : List.of("treaty1", "ghostTreaty")) {
            TreatyId t = new TreatyId(id);
            c.add(new Action.AcceptTreaty(t));
            c.add(new Action.DeclineTreaty(t));
            c.add(new Action.BreakTreaty(t));
        }
        for (String id : List.of("treaty2", "treaty3", "treaty4", "treaty5")) {
            TreatyId t = new TreatyId(id);
            b.add(new Action.AcceptTreaty(t));
            b.add(new Action.DeclineTreaty(t));
            b.add(new Action.BreakTreaty(t));
        }

        for (FactionId target : factions) {
            c.add(new Action.DeclareWar(target));
            c.add(new Action.Espionage(target, EspionageOperation.SCOUT));
        }
        for (EspionageOperation op : EspionageOperation.values()) {
            c.add(new Action.Espionage(BETA, op));
        }
        b.add(new Action.DeclareWar(GAMMA));
        b.add(new Action.Espionage(GAMMA, EspionageOperation.SABOTAGE));

        for (FleetId f : List.of(FLEET_A, FLEET_B, FLEET_GHOST)) {
            for (SystemId s : List.of(SYS_A, SYS_B, SYS_NEUTRAL, SYS_GHOST)) {
                c.add(new Action.Attack(f, new AttackTarget.OnSystem(s)));
                c.add(new Action.Blockade(f, new BlockadeTarget.OnSystem(s)));
            }
            for (FleetId t : List.of(FLEET_A, FLEET_B, FLEET_GHOST)) {
                c.add(new Action.Attack(f, new AttackTarget.OnFleet(t)));
            }
            for (RouteId r : List.of(ROUTE_B, ROUTE_GHOST)) {
                c.add(new Action.Blockade(f, new BlockadeTarget.OnRoute(r)));
                c.add(new Action.Raid(f, r));
            }
        }
        for (FleetId f : List.of(FLEET_A, FLEET_A2, FLEET_A3, FLEET_B2, FLEET_C)) {
            for (SystemId s : List.of(SYS_A, SYS_B, SYS_NEUTRAL, SYS_C, SYS_D)) {
                b.add(new Action.Attack(f, new AttackTarget.OnSystem(s)));
                b.add(new Action.Blockade(f, new BlockadeTarget.OnSystem(s)));
            }
            for (FleetId t : List.of(FLEET_A, FLEET_A2, FLEET_B, FLEET_B2, FLEET_C)) {
                b.add(new Action.Attack(f, new AttackTarget.OnFleet(t)));
            }
            for (RouteId r : List.of(ROUTE_A, ROUTE_B, ROUTE_C)) {
                b.add(new Action.Blockade(f, new BlockadeTarget.OnRoute(r)));
                b.add(new Action.Raid(f, r));
            }
        }
    }

    // ===== matrix =============================================================

    private static void slice(String state, List<FactionId> actors, List<String> profiles,
                              List<String> nets, Set<String> scope) {
        SLICES.add(new Slice(state, actors, profiles, nets, scope, state.equals("big")));
    }

    private static void defineMatrix() {
        List<String> fix = List.of("fix");
        List<String> allProfiles = List.of("fix", "small", "gate");
        List<String> none = List.of("none");
        List<String> realNets = List.of("empty", "chain", "triangle", "elsewhere", "wide");
        List<FactionId> ab = List.of(ALPHA, BETA);
        List<FactionId> a = List.of(ALPHA);

        for (String core : List.of("base", "war_ab", "custom", "big")) {
            List<FactionId> actors = core.equals("big") ? List.of(ALPHA, BETA, GAMMA) : ab;
            slice(core, actors, fix, none, ALL);
            slice(core, List.of(GHOST), fix, List.of("none", "chain"), UNKNOWN_ACTOR);
            slice(core, actors, fix, realNets, MOVEMENT);
            slice(core, actors, List.of("small", "gate"), none, ECONOMY);
        }
        // The network never changes a rule outside the movement actions.
        slice("war_ab", a, List.of("small"), List.of("chain"), ALL);

        for (String key : STATES.keySet()) {
            if (key.startsWith("explored_")) {
                slice(key, a, fix, List.of("none", "chain", "elsewhere"), Set.of("Explore"));
            } else if (key.startsWith("stock_")) {
                slice(key, a, allProfiles, none, SPENDING);
            } else if (key.startsWith("treaty_")) {
                slice(key, ab, fix, none, HOSTILE);
            } else if (key.startsWith("offer_") || key.startsWith("tick_")) {
                slice(key, ab, fix, none, TRADES);
            } else if (key.startsWith("terraformer_") || key.startsWith("shipyard_")
                    || key.startsWith("slot") || key.startsWith("drive_") || key.startsWith("tech_")) {
                slice(key, a, allProfiles, none, ECONOMY);
            } else if (key.startsWith("fleet_")) {
                slice(key, a, fix, List.of("none", "empty", "chain", "triangle", "elsewhere"), MOVEMENT);
            }
        }
    }

    // ===== output =============================================================

    /**
     * Makes a state's JSON independent of the iteration order of the unordered
     * Java maps and sets behind it: object keys are sorted everywhere, and so are
     * the arrays that come from sets.
     */
    private static void normalise(JsonNode node) {
        if (node instanceof ObjectNode obj) {
            List<String> names = new ArrayList<>();
            obj.fieldNames().forEachRemaining(names::add);
            names.sort(Comparator.naturalOrder());
            Map<String, JsonNode> fields = new LinkedHashMap<>();
            for (String name : names) {
                fields.put(name, obj.get(name));
            }
            obj.removeAll();
            obj.setAll(fields);
            for (String field : List.of("wars", "exploredSystems", "revealedIntel")) {
                if (obj.get(field) instanceof ArrayNode arr) {
                    List<JsonNode> items = new ArrayList<>();
                    arr.forEach(items::add);
                    items.sort(Comparator.comparing(JsonNode::toString));
                    arr.removeAll();
                    arr.addAll(items);
                }
            }
        }
        node.forEach(ValidatorReferenceDump::normalise);
    }

    private static String verdict(ValidationResult r) throws Exception {
        if (r instanceof ValidationResult.Rejected rej) {
            return "R\t" + rej.code().name() + "\t" + rej.treatyId().map(TreatyId::value).orElse("-")
                    + "\t" + M.writeValueAsString(rej.message());
        }
        return "V";
    }

    public static void main(String[] args) throws Exception {
        PROFILES.put("fix", Fixtures.profile());
        PROFILES.put("small", BalanceProfileLoader.parse(
                Files.readString(Path.of(args[0], "small-default.json"))));
        PROFILES.put("gate", gateProfile());

        NETS.put("none", null);
        NETS.put("empty", LaneNetwork.EMPTY);
        NET_SPECS.put("empty", "-");
        net("chain", SYS_A, SYS_NEUTRAL, 2, SYS_NEUTRAL, SYS_B, 3);
        net("triangle", SYS_A, SYS_B, 1, SYS_B, SYS_NEUTRAL, 1, SYS_NEUTRAL, SYS_A, 4);
        net("elsewhere", new SystemId("farX"), new SystemId("farY"), 1);
        net("wide", SYS_A, SYS_NEUTRAL, 2, SYS_NEUTRAL, SYS_B, 3, SYS_NEUTRAL, SYS_C, 1,
                SYS_C, SYS_D, 6, SYS_NEUTRAL, SYS_GHOST, 1, SYS_GHOST, SYS_B, 1);

        defineStates();
        defineActions();
        defineMatrix();

        PrintStream out = new PrintStream(System.out, false, StandardCharsets.UTF_8);
        for (Map.Entry<String, BalanceProfile> e : PROFILES.entrySet()) {
            out.println("PROFILE\t" + e.getKey() + "\t" + StateHasher.sha256Hex(e.getValue()));
        }
        for (Map.Entry<String, String> e : NET_SPECS.entrySet()) {
            out.println("NET\t" + e.getKey() + "\t" + e.getValue());
        }
        for (Map.Entry<String, GameState> e : STATES.entrySet()) {
            JsonNode tree = M.valueToTree(e.getValue());
            normalise(tree);
            out.println("STATE\t" + e.getKey() + "\t" + StateHasher.sha256Hex(e.getValue())
                    + "\t" + M.writeValueAsString(tree));
        }
        Map<Action, String> ids = new LinkedHashMap<>();
        List<Action> all = new ArrayList<>(COMMON);
        all.addAll(BIG_ONLY);
        for (Action action : all) {
            if (ids.containsKey(action)) {
                continue; // the pools overlap on a few generic actions
            }
            String id = String.format("a%03d", ids.size());
            ids.put(action, id);
            // Jackson would tag an UnknownAction with its class name; the wire
            // form an agent actually sends carries the unrecognised label.
            String json = action instanceof UnknownAction u
                    ? "{\"type\":" + M.writeValueAsString(u.type()) + "}"
                    : M.writeValueAsString(action);
            out.println("ACTION\t" + id + "\t" + json);
        }
        Set<String> seen = new java.util.HashSet<>();
        for (Slice s : SLICES) {
            GameState state = STATES.get(s.state());
            List<Action> pool = new ArrayList<>(COMMON);
            if (s.bigIds()) {
                pool.addAll(BIG_ONLY);
            }
            for (FactionId actor : s.actors()) {
                for (String profileKey : s.profiles()) {
                    for (String netKey : s.nets()) {
                        for (Action action : pool) {
                            if (!s.scope().isEmpty()
                                    && !s.scope().contains(action.getClass().getSimpleName())) {
                                continue;
                            }
                            String id = s.state() + "\t" + actor.value() + "\t" + profileKey
                                    + "\t" + netKey + "\t" + ids.get(action);
                            if (!seen.add(id)) {
                                continue;
                            }
                            BalanceProfile profile = PROFILES.get(profileKey);
                            ValidationResult r = netKey.equals("none")
                                    ? ActionValidator.validate(state, actor, action, profile)
                                    : ActionValidator.validate(state, actor, action, profile, NETS.get(netKey));
                            out.println("CASE\t" + id + "\t" + verdict(r));
                        }
                    }
                }
            }
        }
        out.flush();
    }
}
